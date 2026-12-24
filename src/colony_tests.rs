//! The program on top of whole colonies of nodes on this machine: room
//! visits, files and the chat question, through the pheromone API only.

use crate::proto::testing::{node, node_hosting};
use crate::proto::{Incoming, Kind, Msg, Offers, Session, Tx};
use pheromone::testing::wait_for;
use pheromone::{Mode, NOT_AVAILABLE, Node};
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn visiting_a_room_over_the_network() {
    let room_dir = crate::bbs::tests::test_room_copy("network");
    let _cleanup = crate::bbs::tests::TestRoom(room_dir.clone());
    let (host, host_sessions) = node_hosting("roomhost", Mode::Direct, None);
    let (guest, _g) = node("guest", Mode::Direct, Some(host.port()));
    guest.tick();
    assert!(guest.colony().iter().any(|a| a.name == "roomhost" && a.bbs()), "{:?}", guest.colony());

    let room = crate::bbs::Room::open(&room_dir).unwrap();
    let h = Arc::clone(&host);
    thread::spawn(move || {
        for s in host_sessions {
            crate::chat::serve_other(&h, Some(&room), s);
        }
    });
    let mut c = crate::proto::open(&guest, "roomhost", Kind::Bbs, |_| false).unwrap();
    let mut seen = String::new();
    let mut read_until = |c: &mut Session, want: &str| {
        while !seen.contains(want) {
            match c.rx.recv().unwrap() {
                Msg::BbsOut(b) => seen.push_str(&String::from_utf8_lossy(&b)),
                Msg::Close(r) => panic!("closed early: {r}, seen {seen:?}"),
                _ => {}
            }
        }
    };
    read_until(&mut c, "Hello guest");
    c.tx.send(&Msg::BbsKey("q".into())).unwrap();
    read_until(&mut c, "See you soon");
    loop {
        match c.rx.recv() {
            Ok(Msg::Close(_)) | Err(_) => break,
            _ => {}
        }
    }
}

/// A TCP relay that can go silent: once cut, it swallows everything in
/// both directions and keeps both sockets open, like a visitor whose
/// network died without closing the connection.
fn blackhole(to: SocketAddr) -> (SocketAddr, Arc<AtomicBool>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let cut = Arc::new(AtomicBool::new(false));
    let c = Arc::clone(&cut);
    thread::spawn(move || {
        for a in l.incoming() {
            let Ok(a) = a else { continue };
            let b = TcpStream::connect(to).unwrap();
            for (mut from, mut into) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)] {
                let cut = Arc::clone(&c);
                thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match std::io::Read::read(&mut from, &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) if !cut.load(Ordering::SeqCst) => {
                                if into.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                            Ok(_) => {}
                        }
                    }
                    // Keep the other socket open: silence, not a close.
                    let _keep = into;
                    if cut.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_secs(3600));
                    }
                });
            }
        }
    });
    (addr, cut)
}

/// Opens a room visit and reads until the greeting, answering Ping
/// like a real visitor does, until the connection ends.
fn visit(guest: &Node, target: &str) -> Tx {
    let c = crate::proto::open(guest, target, Kind::Bbs, |_| true).unwrap();
    let Session { tx, mut rx, .. } = c;
    let (greeted_tx, greeted) = mpsc::channel();
    let pong = tx.clone();
    thread::spawn(move || {
        let mut seen = String::new();
        while let Ok(m) = rx.recv() {
            match m {
                Msg::BbsOut(b) => {
                    seen.push_str(&String::from_utf8_lossy(&b));
                    if seen.contains("Hello") {
                        let _ = greeted_tx.send(());
                    }
                }
                Msg::Ping => {
                    let _ = pong.send(&Msg::Pong);
                }
                Msg::Close(_) => break,
                _ => {}
            }
        }
    });
    greeted.recv_timeout(Duration::from_secs(10)).expect("no greeting from the room");
    tx
}

/// Visitors who leave, cleanly or not, must not stay in the room. A
/// visitor whose network dies sends nothing more: the host notices the
/// silence and frees the seat.
#[test]
fn visitors_who_vanish_leave_the_room() {
    let room_dir = crate::bbs::tests::test_room_copy("vanish");
    let _cleanup = crate::bbs::tests::TestRoom(room_dir.clone());
    let (host, host_sessions) = node_hosting("vanishhost", Mode::Direct, None);
    let (guest, _g) = node("vanisher", Mode::Direct, Some(host.port()));
    guest.tick();

    let room = crate::bbs::Room::open(&room_dir).unwrap();
    let (h, r) = (Arc::clone(&host), Arc::clone(&room));
    thread::spawn(move || {
        for s in host_sessions {
            crate::chat::serve_other(&h, Some(&r), s);
        }
    });

    // Says goodbye.
    let polite = visit(&guest, "vanishhost");
    // Closes the socket without a word.
    let abrupt = visit(&guest, "vanishhost");
    // Its network dies: nothing more arrives, nothing is closed.
    let (relay, cut) = blackhole(SocketAddr::from(([127, 0, 0, 1], host.port())));
    let silent = visit(&guest, &relay.to_string());
    wait_for("three visitors in the room", Duration::from_secs(10), || room.visitors() == 3);

    polite.send(&Msg::Close("left".into())).unwrap();
    abrupt.shutdown();
    drop(abrupt);
    wait_for("the visitors who left are still in the room", Duration::from_secs(10), || room.visitors() == 1);

    cut.store(true, Ordering::SeqCst);
    wait_for("the visitor whose network died is still in the room", crate::bbs::SESSION_TIMEOUT * 3, || {
        room.visitors() == 0
    });
    drop(silent);
}

/// Every chat is asked about first, before anything connects. The caller
/// learns only "not available" for any no, a caller who gives up while it
/// rings is noticed, and an accepted chat is one to one and can be closed by
/// either side at any moment.
#[test]
fn a_chat_starts_only_when_accepted() {
    use crate::chat::{Answer, await_accept, wait_ring};
    let (callee, sessions) = node("callee", Mode::Direct, None);
    let (caller, _c) = node("caller", Mode::Direct, Some(callee.port()));
    crate::proto::set_chats(&callee, true);
    caller.tick();

    // Rings: the caller's result and the callee's answer.
    let ring = |answer: Option<bool>, cancel: &AtomicBool| {
        thread::scope(|sc| {
            let calling =
                sc.spawn(|| crate::proto::open_until(&caller, "callee", Kind::Chat, |_| false, cancel));
            let Incoming::Ring(r) = sessions.recv_timeout(Duration::from_secs(10)).unwrap() else {
                panic!("expected a ring")
            };
            let who = crate::chat::caller(&callee, &r.peer);
            assert!(who.starts_with("caller@") && who.contains(" (IT)"), "{who}");
            let (yes, decided) = mpsc::channel();
            if let Some(a) = answer {
                yes.send(a).unwrap();
            }
            let a = wait_ring(r, &decided);
            drop(yes);
            (calling.join().unwrap(), a)
        })
    };
    let not_available = |r: anyhow::Result<Session>| {
        let e = format!("{:#}", r.err().expect("the call went through"));
        assert!(e.contains(NOT_AVAILABLE), "{e}");
    };
    let go = AtomicBool::new(false);

    // Declined, and nobody answers: the caller cannot tell them apart.
    let (r, a) = ring(Some(false), &go);
    not_available(r);
    assert!(matches!(a, Answer::Declined));
    let (r, a) = ring(None, &go);
    not_available(r);
    assert!(matches!(a, Answer::Unanswered));

    // The caller gives up while it rings: noticed at once.
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let a = thread::scope(|sc| {
        let calling =
            sc.spawn(|| crate::proto::open_until(&caller, "callee", Kind::Chat, |_| false, &cancel));
        let Incoming::Ring(r) = sessions.recv_timeout(Duration::from_secs(10)).unwrap() else {
            panic!("expected a ring")
        };
        let (_yes, decided) = mpsc::channel::<bool>();
        let waiting = sc.spawn(move || wait_ring(r, &decided));
        cancel.store(true, Ordering::Relaxed);
        assert!(calling.join().unwrap().is_err());
        waiting.join().unwrap()
    });
    assert!(matches!(a, Answer::HungUp), "the callee did not notice");
    assert!(start.elapsed() < pheromone::RING_TIMEOUT);

    // Accepted: the chat flows both ways, then the callee hangs up.
    let (c, a) = ring(Some(true), &go);
    let mut c = c.unwrap();
    await_accept(&mut c).unwrap();
    let Answer::Accepted(mut s) = a else { panic!("not accepted") };
    c.tx.send(&Msg::Chat("hello".into())).unwrap();
    assert_eq!(s.rx.recv().unwrap(), Msg::Chat("hello".into()));
    s.tx.send(&Msg::Chat("hello to you".into())).unwrap();
    assert_eq!(c.rx.recv().unwrap(), Msg::Chat("hello to you".into()));
    s.tx.send(&Msg::Close("left".into())).unwrap();
    assert_eq!(c.rx.recv().unwrap(), Msg::Close("left".into()));

    // Accepted again, now the caller hangs up.
    let (c, a) = ring(Some(true), &go);
    let mut c = c.unwrap();
    await_accept(&mut c).unwrap();
    let Answer::Accepted(mut s) = a else { panic!("not accepted") };
    c.tx.send(&Msg::Close("left".into())).unwrap();
    assert_eq!(s.rx.recv().unwrap(), Msg::Close("left".into()));
}

/// A visitor flooding the room with keys is sent away. The room stays
/// open for the others.
#[test]
fn a_flooding_visitor_is_sent_away() {
    let room_dir = crate::bbs::tests::test_room_copy("flood");
    let _cleanup = crate::bbs::tests::TestRoom(room_dir.clone());
    let (host, host_sessions) = node_hosting("floodhost", Mode::Direct, None);
    let (guest, _g) = node("flooder", Mode::Direct, Some(host.port()));
    guest.tick();
    let room = crate::bbs::Room::open(&room_dir).unwrap();
    let (h, r) = (Arc::clone(&host), Arc::clone(&room));
    thread::spawn(move || {
        for s in host_sessions {
            crate::chat::serve_other(&h, Some(&r), s);
        }
    });

    let mut c = crate::proto::open(&guest, "floodhost", Kind::Bbs, |_| false).unwrap();
    // Long keys and many of them. "2" opens the guestbook, which waits
    // for typed text: none of these keys would ever end the visit.
    let big = "x".repeat(16 * 1024);
    let reason = thread::scope(|s| {
        let Session { tx, rx, .. } = &mut c;
        s.spawn(move || {
            for i in 0..20_000 {
                let k = if i % 2 == 0 { big.clone() } else { "a".to_string() };
                if tx.send(&Msg::BbsKey(k)).is_err() {
                    break;
                }
            }
        });
        loop {
            match rx.recv() {
                Ok(Msg::Close(r)) => break r,
                Ok(_) => {}
                Err(e) => panic!("connection ended without a reason: {e:#}"),
            }
        }
    });
    assert_eq!(reason, "flooding");
    wait_for("the flooder is still in the room", Duration::from_secs(10), || room.visitors() == 0);

    // The room still welcomes the next visitor.
    let _next = visit(&guest, "floodhost");
    assert_eq!(room.visitors(), 1);
}

#[test]
fn downloading_from_a_room() {
    use crate::files::{Event, Transfers};
    let room_dir = crate::bbs::tests::test_room_copy("download");
    let _cleanup = crate::bbs::tests::TestRoom(room_dir.clone());
    let downloads = std::env::temp_dir().join(format!("antwire-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&downloads);
    let (host, host_sessions) = node_hosting("filehost", Mode::Direct, None);
    let (guest, _g) = node("leech", Mode::Direct, Some(host.port()));
    guest.tick();
    let room = crate::bbs::Room::open(&room_dir).unwrap();
    let h = Arc::clone(&host);
    thread::spawn(move || {
        for s in host_sessions {
            crate::chat::serve_other(&h, Some(&room), s);
        }
    });

    let c = crate::proto::open(&guest, "filehost", Kind::Bbs, |_| false).unwrap();
    let Session { tx, mut rx, .. } = c;
    let (ev_tx, ev_rx) = mpsc::channel();
    let ev_tx = Mutex::new(ev_tx);
    let t = Transfers::new(tx.clone(), downloads.clone(), move |e| {
        let _ = ev_tx.lock().unwrap().send(e);
    });
    let t2 = Arc::clone(&t);
    thread::spawn(move || {
        while let Ok(m) = rx.recv() {
            t2.handle(&m);
        }
    });
    for k in ["3", "1"] {
        tx.send(&Msg::BbsKey(k.into())).unwrap();
    }
    let saved = loop {
        match ev_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Offered { id, name, .. } => {
                assert_eq!(name, "hello.txt");
                t.accept(id).unwrap();
            }
            Event::Received { path, .. } => break path,
            Event::Failed { reason, .. } => panic!("{reason}"),
            _ => {}
        }
    };
    assert_eq!(std::fs::read(saved).unwrap(), std::fs::read(room_dir.join("pub/hello.txt")).unwrap());
    let _ = std::fs::remove_dir_all(&downloads);
}

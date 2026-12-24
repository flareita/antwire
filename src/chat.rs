//! Chat requests: asking the person called, the caller's wait and who may
//! ring. Chats and files live only in the interface. Without it a node
//! hosts its room and refuses chats.

use crate::bbs::Room;
use crate::proto::{Incoming, Kind, Msg, Ring, Session};
use pheromone::{NOT_AVAILABLE, Node, Peer, RING_TIMEOUT, Seen};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};
/// After a request is declined or unanswered, the same node may not ring
/// again for this long.
pub const RING_HOLD: Duration = if cfg!(test) { Duration::from_secs(1) } else { Duration::from_secs(5 * 60) };

// ---------------------------------------------------------------- asking

/// How a chat request ended on the side that was called.
pub enum Answer {
    /// Accepted: the chat starts on this connection.
    Accepted(Box<Session>),
    Declined,
    Unanswered,
    /// The caller gave up while it was ringing.
    HungUp,
    /// Accepted, but no direct connection got through.
    Failed(String),
}

/// Who is calling, for the question shown before a chat is accepted:
/// name, country and whether we know this key. Never the address.
pub fn caller(node: &Node, peer: &Peer) -> String {
    let name = node.display(peer);
    let country = node.country_of(peer.key.as_bytes());
    let country = if country.is_empty() { "--".to_string() } else { country };
    let fp = pheromone::fingerprint(&peer.key);
    match node.seen(peer) {
        Seen::Same => format!("{name} ({country}), known"),
        Seen::Changed => {
            format!("WARNING {name} ({country}) has a different key than before, fingerprint {fp}")
        }
        Seen::New => format!("{name} ({country}), first contact, fingerprint {fp}"),
    }
}

/// Whether the caller is still waiting. While it rings the caller sends
/// nothing, so any byte or the end of the stream means it hung up.
fn still_calling(conn: &Session) -> bool {
    conn.rx.quiet()
}

/// A chat to a bare address (`/connect`) rings on its connection: waits
/// for the person called to answer through `decided`, watching the caller
/// meanwhile. A no of any kind reaches the caller as `not available`.
pub fn wait_answer(conn: Session, decided: &Receiver<bool>) -> Answer {
    let start = Instant::now();
    loop {
        if !still_calling(&conn) {
            return Answer::HungUp;
        }
        match decided.recv_timeout(Duration::from_millis(200)) {
            Ok(true) => {
                if !still_calling(&conn) || conn.tx.send(&Msg::ChatAccept).is_err() {
                    return Answer::HungUp;
                }
                return Answer::Accepted(Box::new(conn));
            }
            Ok(false) | Err(RecvTimeoutError::Disconnected) => {
                let _ = conn.tx.send(&Msg::Close(NOT_AVAILABLE.into()));
                return Answer::Declined;
            }
            Err(RecvTimeoutError::Timeout) if start.elapsed() >= RING_TIMEOUT => {
                let _ = conn.tx.send(&Msg::Close(NOT_AVAILABLE.into()));
                return Answer::Unanswered;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// A chat by name rings before anything is connected: waits for the person
/// called to answer through `decided`, watching the caller meanwhile. Only
/// a yes connects the two sides.
pub fn wait_ring(ring: Ring, decided: &Receiver<bool>) -> Answer {
    let start = Instant::now();
    loop {
        if ring.gone() {
            return Answer::HungUp;
        }
        match decided.recv_timeout(Duration::from_millis(200)) {
            Ok(true) => {
                if ring.gone() {
                    return Answer::HungUp;
                }
                return match ring.accept() {
                    Ok(conn) => Answer::Accepted(Box::new(conn)),
                    Err(e) => Answer::Failed(format!("{e:#}")),
                };
            }
            Ok(false) | Err(RecvTimeoutError::Disconnected) => {
                ring.decline();
                return Answer::Declined;
            }
            Err(RecvTimeoutError::Timeout) if start.elapsed() >= RING_TIMEOUT => {
                ring.decline();
                return Answer::Unanswered;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The caller's side: waits until the other side accepts. An error says
/// why not: declined, no answer, busy. The interface does the same in the
/// reader of a ringing tab.
#[cfg(test)]
pub fn await_accept(conn: &mut Session) -> anyhow::Result<()> {
    let limit = RING_TIMEOUT + Duration::from_secs(15);
    conn.rx.set_timeout(Some(limit))?;
    let r = loop {
        match conn.rx.recv() {
            Ok(Msg::ChatAccept) => break Ok(()),
            Ok(Msg::Close(r)) => break Err(anyhow::anyhow!("{}", pheromone::clean(&r))),
            Ok(_) => {}
            Err(_) => break Err(anyhow::anyhow!("no answer")),
        }
    };
    conn.rx.set_timeout(None)?;
    r
}

/// Who may ring now. One request waits at a time, one chat per node, and
/// a node declined or unanswered waits `RING_HOLD` before ringing again.
#[derive(Default)]
pub struct Doorbell {
    ringing: Option<[u8; 32]>,
    held: HashMap<[u8; 32], Instant>,
}

impl Doorbell {
    /// Lets `key` ring, or says why not. `chatting` is true when a chat
    /// with this node is already open.
    pub fn ring(&mut self, key: [u8; 32], chatting: bool, now: Instant) -> Result<(), &'static str> {
        self.held.retain(|_, until| *until > now);
        if chatting {
            return Err("already chatting");
        }
        if self.held.contains_key(&key) {
            return Err("not now, try later");
        }
        if self.ringing.is_some() {
            return Err("busy");
        }
        self.ringing = Some(key);
        Ok(())
    }

    /// The request of `key` ended with `answer`.
    pub fn ended(&mut self, key: [u8; 32], answer: &Answer, now: Instant) {
        if self.ringing == Some(key) {
            self.ringing = None;
        }
        if matches!(answer, Answer::Declined | Answer::Unanswered) {
            self.held.insert(key, now + RING_HOLD);
        }
    }
}

/// Hosts a room visitor in its own thread, or refuses the session. Without
/// the interface nobody answers a chat.
pub fn serve_other(node: &Arc<Node>, room: Option<&Arc<Room>>, incoming: Incoming) {
    let s = match incoming {
        Incoming::Session(s) => s,
        Incoming::Ring(r) => return r.decline(),
    };
    match (s.kind, room) {
        (Kind::Bbs, Some(room)) => {
            let (node, room) = (Arc::clone(node), Arc::clone(room));
            std::thread::spawn(move || crate::bbs::host(&node, &room, s));
        }
        (Kind::Bbs, None) => {
            let _ = s.tx.send(&Msg::Close("no BBS room here".into()));
        }
        _ => {
            let _ = s.tx.send(&Msg::Close(NOT_AVAILABLE.into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_doorbell_lets_one_ring_at_a_time() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let t0 = Instant::now();
        let mut bell = Doorbell::default();
        assert!(bell.ring(a, false, t0).is_ok());
        // One request waits at a time.
        assert_eq!(bell.ring(b, false, t0), Err("busy"));
        // a is declined: b may ring now, a must wait.
        bell.ended(a, &Answer::Declined, t0);
        assert!(bell.ring(b, false, t0).is_ok());
        bell.ended(b, &Answer::HungUp, t0);
        assert_eq!(bell.ring(a, false, t0), Err("not now, try later"));
        // Hanging up holds nobody back.
        assert!(bell.ring(b, false, t0).is_ok());
        bell.ended(b, &Answer::HungUp, t0);
        // A node already in a chat with us cannot open a second one.
        assert_eq!(bell.ring(b, true, t0), Err("already chatting"));
        // After the hold, a rings again.
        assert!(bell.ring(a, false, t0 + RING_HOLD + Duration::from_millis(1)).is_ok());
    }
}

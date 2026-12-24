//! antwire on top of pheromone: its network, its two services, the flags
//! it announces and its messages. The type bytes and the encodings are
//! those of antwire 1.0, so 1.0 nodes and these ones talk.
//!
//! It also answers calls the way antwire does: a room visit is let in at
//! once when this node hosts a room, a chat rings only when someone is at
//! the interface, anything else is declined.

use crate::gate::{Gate, Refused};
use anyhow::{Result, anyhow, bail};
use pheromone::{Ant, Cipher, Identity, Node, Peer, Service, Settings};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// The network of every antwire node.
pub const NETWORK: &str = "antwire";
/// The proof of work of every key of the network.
pub const KEY_BITS: u32 = pheromone::DEFAULT_KEY_BITS;

const CHAT: Service = Service::new(1);
const BBS: Service = Service::new(2);

/// What a node announces: it hosts a room, someone at its interface takes
/// chats, its room is a program rather than a BBS.
pub const FLAG_BBS: u8 = 1;
pub const FLAG_CHAT: u8 = 2;
pub const FLAG_PROGRAM: u8 = 8;

pub const MAX_CHAT: usize = 4096;
pub const MAX_CHUNK: usize = 32 * 1024;

/// What a session is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Chat,
    Bbs,
}

impl Kind {
    fn service(self) -> Service {
        match self {
            Kind::Chat => CHAT,
            Kind::Bbs => BBS,
        }
    }

    fn of(s: Service) -> Option<Kind> {
        match s {
            CHAT => Some(Kind::Chat),
            BBS => Some(Kind::Bbs),
            _ => None,
        }
    }
}

/// The messages of a chat or a room visit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    Close(String),
    Ping,
    Pong,
    Chat(String),
    /// The person called answered yes: the chat starts. Until then the
    /// caller sends nothing but Close.
    ChatAccept,
    FileOffer {
        id: u32,
        name: String,
        size: u64,
        sha256: [u8; 32],
    },
    /// `offset` bytes are already here, `prefix` is their SHA-256 (zeros if none).
    FileAccept {
        id: u32,
        offset: u64,
        prefix: [u8; 32],
    },
    FileReject {
        id: u32,
    },
    /// The sender starts at `offset`: the accepted one, or 0 if the prefix differed.
    FileFrom {
        id: u32,
        offset: u64,
    },
    /// Either side stops a transfer.
    FileCancel {
        id: u32,
        reason: String,
    },
    FileData {
        id: u32,
        data: Vec<u8>,
    },
    /// From the sender: all data sent. From the receiver: checked and saved.
    FileEnd {
        id: u32,
    },
    BbsOut(Vec<u8>),
    BbsKey(String),
    /// The room asks the visitor to open a chat with its host.
    BbsChat,
    BbsResize {
        cols: u16,
        rows: u16,
    },
    /// The room's title, sent by the host at the start of a visit. Empty
    /// when the room has none.
    BbsTitle(String),
    /// A type this version does not know. Ignored by the receiver.
    Unknown(u8),
}

/// Big-endian fields, as in pheromone.
#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn u64(mut self, v: u64) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn raw(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
    /// A string with a u16 length, cut at a character boundary.
    fn str(self, s: &str) -> Self {
        let mut end = s.len().min(u16::MAX as usize);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(end as u16).raw(&s.as_bytes()[..end])
    }
    fn blob(self, b: &[u8]) -> Self {
        self.u32(b.len() as u32).raw(b)
    }
}

struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            bail!("message too short");
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("length checked"))
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.array()?))
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| anyhow!("invalid UTF-8"))
    }
    fn blob(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
}

impl Msg {
    fn wire(&self) -> pheromone::Msg {
        let app = |kind: u8, o: Out| pheromone::Msg::App { kind, data: o.0 };
        let o = Out::default();
        match self {
            Msg::Close(r) => pheromone::Msg::Close(r.clone()),
            Msg::Ping => pheromone::Msg::Ping,
            Msg::Pong => pheromone::Msg::Pong,
            Msg::Chat(t) => app(0x10, o.str(t)),
            Msg::ChatAccept => app(0x11, o),
            Msg::FileOffer { id, name, size, sha256 } => {
                app(0x20, o.u32(*id).str(name).u64(*size).raw(sha256))
            }
            Msg::FileAccept { id, offset, prefix } => app(0x21, o.u32(*id).u64(*offset).raw(prefix)),
            Msg::FileReject { id } => app(0x22, o.u32(*id)),
            Msg::FileData { id, data } => app(0x23, o.u32(*id).blob(data)),
            Msg::FileEnd { id } => app(0x24, o.u32(*id)),
            Msg::FileFrom { id, offset } => app(0x25, o.u32(*id).u64(*offset)),
            Msg::FileCancel { id, reason } => app(0x26, o.u32(*id).str(reason)),
            Msg::BbsOut(d) => app(0x30, o.blob(d)),
            Msg::BbsKey(k) => app(0x31, o.str(k)),
            Msg::BbsResize { cols, rows } => app(0x32, o.u16(*cols).u16(*rows)),
            Msg::BbsChat => app(0x33, o),
            Msg::BbsTitle(t) => app(0x34, o.str(t)),
            Msg::Unknown(t) => app(*t, o),
        }
    }

    fn from_wire(m: pheromone::Msg) -> Result<Msg> {
        let (kind, data) = match m {
            pheromone::Msg::Close(r) => return Ok(Msg::Close(r)),
            pheromone::Msg::Ping => return Ok(Msg::Ping),
            pheromone::Msg::Pong => return Ok(Msg::Pong),
            pheromone::Msg::App { kind, data } => (kind, data),
        };
        let mut r = In(&data);
        Ok(match kind {
            0x10 => {
                let t = r.str()?;
                if t.len() > MAX_CHAT {
                    bail!("chat message too long");
                }
                Msg::Chat(t)
            }
            0x11 => Msg::ChatAccept,
            0x20 => Msg::FileOffer { id: r.u32()?, name: r.str()?, size: r.u64()?, sha256: r.array()? },
            0x21 => Msg::FileAccept { id: r.u32()?, offset: r.u64()?, prefix: r.array()? },
            0x22 => Msg::FileReject { id: r.u32()? },
            0x23 => Msg::FileData { id: r.u32()?, data: r.blob()?.to_vec() },
            0x24 => Msg::FileEnd { id: r.u32()? },
            0x25 => Msg::FileFrom { id: r.u32()?, offset: r.u64()? },
            0x26 => Msg::FileCancel { id: r.u32()?, reason: r.str()? },
            0x30 => Msg::BbsOut(r.blob()?.to_vec()),
            0x31 => Msg::BbsKey(r.str()?),
            0x32 => Msg::BbsResize { cols: r.u16()?, rows: r.u16()? },
            0x33 => Msg::BbsChat,
            0x34 => Msg::BbsTitle(r.str()?),
            t => Msg::Unknown(t),
        })
    }
}

/// An open chat or room visit.
pub struct Session {
    pub peer: Peer,
    pub kind: Kind,
    pub cipher: Cipher,
    pub tx: Tx,
    pub rx: Rx,
}

impl Session {
    /// None for a service antwire does not have.
    fn new(s: pheromone::Session) -> Option<Session> {
        let kind = Kind::of(s.service)?;
        Some(Session { peer: s.peer, kind, cipher: s.cipher, tx: Tx(s.tx), rx: Rx(s.rx) })
    }

    /// A pheromone session, for tests: the services 1 and 2 are a chat
    /// and a room visit.
    #[cfg(test)]
    pub fn of(s: pheromone::Session) -> Session {
        Session::new(s).expect("service 1 or 2")
    }
}

/// The sending half. Clones share the connection.
#[derive(Clone)]
pub struct Tx(pheromone::Tx);

impl Tx {
    pub fn send(&self, m: &Msg) -> Result<()> {
        self.0.send(&m.wire())
    }

    pub fn shutdown(&self) {
        self.0.shutdown();
    }

    /// Whether both send on the same connection.
    pub fn same(&self, other: &Tx) -> bool {
        self.0.same(&other.0)
    }
}

/// The receiving half.
pub struct Rx(pheromone::Rx);

impl Rx {
    pub fn recv(&mut self) -> Result<Msg> {
        Msg::from_wire(self.0.recv()?)
    }

    pub fn set_timeout(&self, t: Option<Duration>) -> Result<()> {
        self.0.set_timeout(t)
    }

    pub fn quiet(&self) -> bool {
        self.0.quiet()
    }
}

/// A chat call ringing here.
pub struct Ring {
    pub peer: Peer,
    inner: pheromone::Ring,
}

impl Ring {
    pub fn gone(&self) -> bool {
        self.inner.gone()
    }

    /// Says yes and tells the caller the chat starts.
    pub fn accept(self) -> Result<Session> {
        let s = Session::new(self.inner.accept()?).expect("a call of ours");
        if s.kind == Kind::Chat {
            s.tx.send(&Msg::ChatAccept)?;
        }
        Ok(s)
    }

    pub fn decline(self) {
        self.inner.decline();
    }
}

/// What reaches the interface or the server: a session already open, such
/// as a room visit or a chat by bare address, or a chat still ringing.
pub enum Incoming {
    Session(Session),
    Ring(Ring),
}

/// The calls of a node, for `answer`. Dropped, every call is declined.
pub type Calls = Receiver<pheromone::Incoming>;

/// Where `answer` hands what is left for the interface or the server.
pub type Take = Arc<dyn Fn(Incoming) + Send + Sync>;

/// Starts a node of the antwire network.
pub fn start(
    mut settings: Settings,
    id: Identity,
    dir: PathBuf,
    background: bool,
) -> Result<(Arc<Node>, Calls)> {
    settings.network = NETWORK.into();
    Node::start(settings, id, dir, background)
}

/// Answers the calls of `node` as antwire does, in this thread, for as
/// long as the node runs. A room visit is let in at once when we host a
/// room, a chat rings when someone is at the interface: those and the
/// sessions opened by address go to `take`. Anything else is declined, and
/// so is every call `gate` refuses: it only learns `not available`.
pub fn answer(node: &Arc<Node>, calls: Calls, gate: &Gate, take: Take) {
    for call in calls {
        match call {
            pheromone::Incoming::Ring(r) if !admits(node, gate, &r.peer) => r.decline(),
            pheromone::Incoming::Session(s) if !admits(node, gate, &s.peer) => {
                let _ = s.tx.send(&pheromone::Msg::Close(pheromone::NOT_AVAILABLE.into()));
            }
            pheromone::Incoming::Ring(r) => {
                let flags = node.flags();
                match Kind::of(r.service) {
                    // A visit: let in at once, a room asks nobody. It may
                    // take seconds, the other calls do not wait for it.
                    Some(Kind::Bbs) if flags & FLAG_BBS != 0 => {
                        let (node, take) = (Arc::clone(node), Arc::clone(&take));
                        std::thread::spawn(move || match r.accept().map(Session::new) {
                            Ok(Some(s)) => take(Incoming::Session(s)),
                            Ok(None) => {}
                            Err(e) => node.log(&format!("a visitor could not connect: {e:#}")),
                        });
                    }
                    Some(Kind::Chat) if flags & FLAG_CHAT != 0 => {
                        take(Incoming::Ring(Ring { peer: r.peer.clone(), inner: r }));
                    }
                    _ => r.decline(),
                }
            }
            // Opened by address: the interface or the server decides. The
            // connection of a service antwire does not have just closes.
            pheromone::Incoming::Session(s) => {
                if let Some(s) = Session::new(s) {
                    take(Incoming::Session(s));
                }
            }
        }
    }
}

/// Whether `gate` lets a node in. A no goes to the log.
fn admits(node: &Node, gate: &Gate, peer: &Peer) -> bool {
    let known = node.seen(peer) == pheromone::Seen::Same;
    let why = match gate.check(&peer.key, known, Instant::now()) {
        Ok(()) => return true,
        Err(Refused::Blocked) => "blocked",
        Err(Refused::New) => "new ants wait after a block",
    };
    node.log(&format!("refused {}, {why}", node.display(peer)));
    false
}

/// Whether the interface runs and takes chats, announced from the next
/// round.
pub fn set_chats(node: &Node, yes: bool) {
    let f = node.flags();
    node.set_flags(if yes { f | FLAG_CHAT } else { f & !FLAG_CHAT });
}

/// Opens a chat or a room visit by name, fingerprint or address.
pub fn open(node: &Node, target: &str, kind: Kind, confirm: impl FnOnce(&Peer) -> bool) -> Result<Session> {
    open_until(node, target, kind, confirm, &AtomicBool::new(false))
}

/// Like `open`. Setting `cancel` gives up while the call rings.
pub fn open_until(
    node: &Node,
    target: &str,
    kind: Kind,
    confirm: impl FnOnce(&Peer) -> bool,
    cancel: &AtomicBool,
) -> Result<Session> {
    let s = node.open_until(target, kind.service(), confirm, cancel)?;
    Ok(Session::new(s).expect("the service we asked for"))
}

/// What a node announced, read from its flags.
pub trait Offers {
    /// It hosts a room: a BBS, or a program when `program` is set too.
    fn bbs(&self) -> bool;
    fn program(&self) -> bool;
    /// Someone is at its interface and takes chats.
    fn chat(&self) -> bool;
}

impl Offers for Ant {
    fn bbs(&self) -> bool {
        self.flags & FLAG_BBS != 0
    }
    fn program(&self) -> bool {
        self.flags & FLAG_PROGRAM != 0
    }
    fn chat(&self) -> bool {
        self.flags & FLAG_CHAT != 0
    }
}

/// Nodes of a test colony, answering their calls as antwire does.
#[cfg(test)]
pub mod testing {
    use super::*;
    use pheromone::Mode;
    use std::sync::mpsc;

    pub fn node(name: &str, mode: Mode, seed: Option<u16>) -> (Arc<Node>, Receiver<Incoming>) {
        answered(pheromone::testing::node(name, mode, seed))
    }

    /// Like `node`, hosting a BBS room.
    pub fn node_hosting(name: &str, mode: Mode, seed: Option<u16>) -> (Arc<Node>, Receiver<Incoming>) {
        answered(pheromone::testing::node_flags(name, mode, seed, FLAG_BBS))
    }

    /// What `answer` leaves, on a channel.
    fn answered((n, calls): (Arc<Node>, Calls)) -> (Arc<Node>, Receiver<Incoming>) {
        let (tx, rx) = mpsc::channel();
        let node = Arc::clone(&n);
        std::thread::spawn(move || {
            answer(&node, calls, &Gate::default(), Arc::new(move |i| drop(tx.send(i))));
        });
        (n, rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Msg> {
        vec![
            Msg::Close("bye".into()),
            Msg::Ping,
            Msg::Pong,
            Msg::Chat("hello 🐜".into()),
            Msg::ChatAccept,
            Msg::FileOffer { id: 7, name: "a.jpg".into(), size: 1234, sha256: [9; 32] },
            Msg::FileAccept { id: 7, offset: 100, prefix: [3; 32] },
            Msg::FileFrom { id: 7, offset: 0 },
            Msg::FileCancel { id: 7, reason: "stop".into() },
            Msg::FileReject { id: 7 },
            Msg::FileData { id: 7, data: vec![1, 2, 3] },
            Msg::FileEnd { id: 7 },
            Msg::BbsOut(b"\x1b[1mhi".to_vec()),
            Msg::BbsKey("enter".into()),
            Msg::BbsResize { cols: 100, rows: 30 },
            Msg::BbsChat,
            Msg::BbsTitle("Winter Wonderlands".into()),
            Msg::Unknown(0x99),
        ]
    }

    #[test]
    fn messages_round_trip() {
        for m in all() {
            assert_eq!(Msg::from_wire(m.wire()).unwrap(), m);
        }
    }

    /// The bytes antwire 1.0 put on the wire, type byte first.
    #[test]
    fn the_bytes_of_1_0() {
        let bytes = |m: &Msg| match m.wire() {
            pheromone::Msg::App { kind, data } => [vec![kind], data].concat(),
            other => panic!("{other:?} is not an application message"),
        };
        assert_eq!(bytes(&Msg::Chat("hi".into())), [0x10, 0, 2, b'h', b'i']);
        assert_eq!(bytes(&Msg::BbsOut(vec![7])), [0x30, 0, 0, 0, 1, 7]);
        assert_eq!(bytes(&Msg::BbsResize { cols: 80, rows: 25 }), [0x32, 0, 80, 0, 25]);
        assert_eq!(bytes(&Msg::FileEnd { id: 1 }), [0x24, 0, 0, 0, 1]);
        let types: Vec<u8> = all()[3..].iter().map(|m| bytes(m)[0]).collect();
        assert_eq!(
            types,
            [0x10, 0x11, 0x20, 0x21, 0x25, 0x26, 0x22, 0x23, 0x24, 0x30, 0x31, 0x32, 0x33, 0x34, 0x99]
        );
        assert_eq!((CHAT.number(), BBS.number()), (1, 2));
    }

    #[test]
    fn bad_messages_fail() {
        let long = pheromone::Msg::App { kind: 0x10, data: Out::default().str(&"x".repeat(MAX_CHAT + 1)).0 };
        assert!(Msg::from_wire(long).is_err());
        for m in all() {
            if let pheromone::Msg::App { kind, data } = m.wire() {
                for cut in 0..data.len() {
                    // Never a panic. Most cuts are errors.
                    let _ = Msg::from_wire(pheromone::Msg::App { kind, data: data[..cut].to_vec() });
                }
            }
        }
    }
}

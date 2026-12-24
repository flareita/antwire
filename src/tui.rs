//! The tabbed interface: `antwire` with no command.
//!
//! F1 is home, the list of known nodes. Every chat or BBS session gets its
//! own tab. Network work runs in threads that report to the interface
//! thread through one channel, so drawing never waits for the network.

use crate::bbs::{Page, Room, SESSION_PING, SESSION_TIMEOUT};
use crate::chat::{Answer, Doorbell, wait_answer, wait_ring};
use crate::files::{Event as FileEvent, Transfers, dropped_files, human, progress_line, typed_paths};
use crate::gate::Gate;
use crate::marks::STAR;
use crate::proto::{Incoming, Kind, Msg, Offers, Ring, Session, Tx};
use crate::term::{COLS, ORANGE, ROWS, emulator, key_name};
use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use crossterm::style::{
    Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
};
use crossterm::{cursor, execute, queue, terminal};
use pheromone::{Ant, GOODBYE_WAIT, NOT_AVAILABLE, Node, Peer, Reach, clean, fingerprint};
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

type TabId = u64;

const HINTS: &str = "Enter BBS, or chat without one · Space favorite · Ctrl+C chat · Ctrl+B BBS · F2-F9 tabs · F12 close · Ctrl+A about · Ctrl+Q quit";
const CHAT_HELP: &str = "/send <file>  /accept  /reject  /cancel  /close  /block  /chat <name>  /bbs <name>  \
                         /help  /exit  · drop a file to send it";
const HOME_HELP: &str = "commands: /chat <name@digits>  /bbs <name@digits>  /connect <host:port>  /nick <name>  /block <name@digits>  /unblock <name@digits>  /help  /exit  · @ after a name adds its digits";
/// One name change a minute, as the colony takes one record a minute.
const NICK_GAP: Duration = Duration::from_secs(60);
const FLASH_TIME: Duration = Duration::from_secs(5);
/// A room tab: the tabs, two rows, the room and the status line.
const BBS_ROWS: u16 = ROWS + 3;
/// A visitor invited after a page has this long to call back.
const INVITE_TIME: Duration = Duration::from_secs(2 * 60);
const MAX_LOG: usize = 2000;

/// What background threads tell the interface.
enum Ui {
    Opened {
        conn: Box<Session>,
        kind: Kind,
        incoming: bool,
    },
    Failed(String),
    /// A connection we started to `target` opened or failed.
    Settled {
        target: String,
        kind: Kind,
    },
    /// Another node asks to chat on a connection to our address.
    Ring(Box<Session>),
    /// Another node calls by name. Nothing is connected until a yes.
    Rang(Box<Ring>),
    /// A call of ours rings: `cancel` gives up.
    Calling {
        target: String,
        cancel: Arc<AtomicBool>,
    },
    /// A chat request we were asked about ended.
    Answered {
        key: [u8; 32],
        answer: Answer,
    },
    /// The node we called accepted the chat.
    Accepted {
        tab: TabId,
    },
    /// A room visitor paged us.
    Page(Page),
    /// We invited a visitor who paged: its call is accepted at once.
    Invited {
        key: [u8; 32],
    },
    Line {
        tab: TabId,
        who: Who,
        text: String,
    },
    Note {
        tab: TabId,
        text: String,
    },
    Bbs {
        tab: TabId,
        bytes: Vec<u8>,
    },
    Ended {
        tab: TabId,
        reason: String,
    },
    Offer {
        tab: TabId,
        id: u32,
        name: String,
        size: u64,
    },
    Ask {
        question: String,
        answer: Sender<bool>,
    },
    /// A room invites us to chat with its host.
    SysopChat {
        tab: TabId,
    },
}

/// A yes/no question in the status line. `gone` is set when it no longer
/// matters, such as a caller who hung up while it rang.
struct Ask {
    question: String,
    answer: Sender<bool>,
    gone: Option<Arc<AtomicBool>>,
    /// Someone calling: the terminal bell rings and the title says who.
    ring: Option<Ringing>,
}

impl Ask {
    fn new(question: String, answer: Sender<bool>) -> Ask {
        Ask { question, answer, gone: None, ring: None }
    }
}

/// A call that rings in the terminal, as a telephone does: two strokes of
/// the bell every few seconds, for as long as a call may wait.
struct Ringing {
    who: String,
    since: Instant,
    rung: u32,
}

impl Ringing {
    fn new(who: &str, now: Instant) -> Ringing {
        // The name comes from the network: nothing in it may reach the
        // terminal as a control sequence.
        let who: String = clean(who).chars().filter(|c| !c.is_control()).take(40).collect();
        Ringing { who, since: now, rung: 0 }
    }
}

/// How often the bell rings, two strokes this far apart each time.
const RING_EVERY: Duration = Duration::from_secs(4);
const RING_GAP: Duration = Duration::from_millis(400);

/// Strokes of the bell due after ringing for `e`.
fn strokes_by(e: Duration) -> u32 {
    let (every, gap, e) = (RING_EVERY.as_millis(), RING_GAP.as_millis(), e.as_millis());
    let n = 2 * (e / every) + 1 + u128::from(e % every >= gap);
    n.min(u128::from(u32::MAX)) as u32
}

#[derive(Clone, Copy, PartialEq)]
enum Who {
    Me,
    Peer,
    Info,
}

/// A line editor.
#[derive(Default)]
struct Input {
    text: Vec<char>,
    cur: usize,
}

impl Input {
    /// Applies a key. Returns the line on Enter.
    fn key(&mut self, k: &KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('u') if ctrl => self.clear(),
            KeyCode::Char(c) if !ctrl => {
                self.text.insert(self.cur, c);
                self.cur += 1;
            }
            KeyCode::Backspace if self.cur > 0 => {
                self.cur -= 1;
                self.text.remove(self.cur);
            }
            KeyCode::Delete if self.cur < self.text.len() => {
                self.text.remove(self.cur);
            }
            KeyCode::Left => self.cur = self.cur.saturating_sub(1),
            KeyCode::Right => self.cur = (self.cur + 1).min(self.text.len()),
            KeyCode::Home => self.cur = 0,
            KeyCode::End => self.cur = self.text.len(),
            KeyCode::Enter => {
                let line: String = self.text.iter().collect();
                self.clear();
                return Some(line);
            }
            _ => {}
        }
        None
    }

    /// `@` after a name: when one node of the colony has that name, its
    /// digits follow, so `ada@` becomes `ada@3f9a1`. Otherwise only
    /// `@` goes in, and the nodes of that name are given back to show.
    fn at(&mut self, colony: &[Ant]) -> Option<String> {
        let start = self.text[..self.cur].iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i + 1);
        let word: String = self.text[start..self.cur].iter().collect::<String>().to_ascii_lowercase();
        let mut named =
            colony.iter().filter(|a| a.name == word).map(|a| a.handle.as_str()).collect::<Vec<_>>();
        named.dedup();
        match named.as_slice() {
            [one] => {
                self.insert(&one[word.len()..]);
                None
            }
            [] => {
                self.insert("@");
                None
            }
            many => {
                self.insert("@");
                Some(many.join("  "))
            }
        }
    }

    fn insert(&mut self, s: &str) {
        for c in s.chars().map(|c| if c.is_control() { ' ' } else { c }) {
            self.text.insert(self.cur, c);
            self.cur += 1;
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.cur = 0;
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The visible part for `width` columns and the cursor column in it.
    fn view(&self, width: usize) -> (String, usize) {
        let width = width.max(1);
        let before: usize = self.text[..self.cur].iter().map(|c| c.width().unwrap_or(0)).sum();
        // Scroll so the cursor stays visible.
        let mut skip_cols = before.saturating_sub(width - 1);
        let mut out = String::new();
        let mut used = 0;
        for c in &self.text {
            let w = c.width().unwrap_or(0);
            if skip_cols > 0 {
                skip_cols = skip_cols.saturating_sub(w);
                continue;
            }
            if used + w > width {
                break;
            }
            out.push(*c);
            used += w;
        }
        (out, before.min(width - 1))
    }
}

/// Cuts `text` into pieces of at most `width` columns.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            lines.push(String::new());
            used = 0;
        }
        lines.last_mut().expect("one line").push(c);
        used += w;
    }
    lines
}

/// `text` cut or padded to exactly `width` columns.
fn fit(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(c);
        used += w;
    }
    let pad = " ".repeat(width - used);
    format!("{out}{pad}")
}

enum Body {
    Chat { log: Vec<(Who, String)>, input: Input, scroll: usize },
    Bbs { parser: Box<vt100::Parser> },
}

struct Tab {
    id: TabId,
    peer: String,
    key: [u8; 32],
    /// The fingerprint of the peer, to find its room by fingerprint too.
    fingerprint: String,
    /// False while a chat we opened still rings: nothing is sent until
    /// the other side accepts.
    accepted: bool,
    body: Body,
    tx: Tx,
    transfers: Arc<Transfers>,
    /// The pinger of a chat runs while this holds: from the moment the chat
    /// is accepted until the session ends.
    pinging: Arc<AtomicBool>,
    alive: bool,
    unread: bool,
    offers: usize,
    note: Option<String>,
}

impl Tab {
    fn label(&self, n: usize) -> String {
        let kind = if matches!(self.body, Body::Bbs { .. }) { " BBS" } else { "" };
        let badge = if !self.alive {
            " ✕"
        } else if !self.accepted {
            " …"
        } else if self.offers > 0 {
            " !"
        } else if self.unread {
            " ●"
        } else {
            ""
        };
        format!(" F{n} {}{kind}{badge} ", self.peer)
    }

    fn log(&mut self, who: Who, text: String) {
        if let Body::Chat { log, scroll, .. } = &mut self.body {
            log.push((who, text));
            if log.len() > MAX_LOG {
                log.drain(..log.len() - MAX_LOG);
            }
            if *scroll > 0 {
                *scroll += 1;
            }
        }
    }

    fn send(&self, m: &Msg) -> bool {
        self.alive && self.tx.send(m).is_ok()
    }
}

struct App {
    node: Arc<Node>,
    /// Where received files go.
    downloads: PathBuf,
    ui: Sender<Ui>,
    tabs: Vec<Tab>,
    /// 0 is home, n is `tabs[n - 1]`.
    current: usize,
    home_input: Input,
    home_sel: usize,
    colony: Vec<Ant>,
    status: String,
    /// How others reach us, shown as a light before the status.
    reach: Reach,
    refreshed: Instant,
    asks: VecDeque<Ask>,
    bell: Doorbell,
    /// The window title we set while a call rang, None while untouched.
    title: Option<String>,
    /// Visitors we invited after a page, until when their call is expected.
    invited: std::collections::HashMap<[u8; 32], Instant>,
    flash: Option<(String, Instant)>,
    /// Our calls still ringing, Esc on home gives them up.
    calling: Vec<(String, Arc<AtomicBool>)>,
    /// Connections we started that have not opened or failed yet. A second
    /// Enter on the same room while it connects must not open it twice.
    connecting: Vec<(String, Kind)>,
    next_id: TabId,
    /// The about window is open, Esc closes it.
    about: bool,
    /// antwire.ini, where /nick writes the name.
    config: Option<PathBuf>,
    /// The favorites, marked with Space, and the nodes refused, with /block.
    gate: Arc<Gate>,
    /// Our room, to send a blocked visitor away.
    room: Option<Arc<Room>>,
    /// When /nick last changed the name.
    nicked: Option<Instant>,
    quit: bool,
    /// The window was asked to grow for rooms, once. Dropped last, it
    /// gives the terminal its size back.
    fit: Option<crate::term::Fit>,
}

impl App {
    fn new(node: Arc<Node>, ui: Sender<Ui>, downloads: PathBuf) -> App {
        let mut app = App {
            node,
            downloads,
            ui,
            tabs: Vec::new(),
            current: 0,
            home_input: Input::default(),
            home_sel: 0,
            colony: Vec::new(),
            status: String::new(),
            reach: Reach::NotYet,
            refreshed: Instant::now() - Duration::from_secs(60),
            asks: VecDeque::new(),
            bell: Doorbell::default(),
            title: None,
            invited: std::collections::HashMap::new(),
            flash: None,
            calling: Vec::new(),
            connecting: Vec::new(),
            next_id: 1,
            about: false,
            config: None,
            gate: Arc::default(),
            room: None,
            nicked: None,
            fit: None,
            quit: false,
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        self.colony = self.node.colony();
        crate::marks::arrange(&mut self.colony, &self.gate);
        self.home_sel = self.home_sel.min(self.colony.len().saturating_sub(1));
        self.status = self.node.status();
        self.reach = self.node.reach();
        self.refreshed = Instant::now();
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), Instant::now()));
    }

    fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn is_current(&self, id: TabId) -> bool {
        self.current > 0 && self.tabs.get(self.current - 1).is_some_and(|t| t.id == id)
    }

    // ------------------------------------------------------------ sessions

    /// Connects in the background. First contacts by address are asked
    /// about in the status line. A room already open is shown instead of
    /// visited twice, and a target still connecting is not dialled again.
    fn open(&mut self, target: String, kind: Kind) {
        if kind == Kind::Bbs
            && let Some(n) = self.room_tab(&target)
        {
            self.current = n;
            self.flash(format!("already in the room of {target}, F{}", n + 1));
            return;
        }
        if self.connecting.iter().any(|(t, k)| *t == target && *k == kind) {
            self.flash(format!("still connecting to {target}..."));
            return;
        }
        self.connecting.push((target.clone(), kind));
        self.flash(format!("connecting to {target}..."));
        connect(Arc::clone(&self.node), self.ui.clone(), target, kind);
    }

    /// The number of the open tab visiting the room of `target`, by
    /// name@digits, by name or by fingerprint (home is 0).
    fn room_tab(&self, target: &str) -> Option<usize> {
        use pheromone::Target;
        let target = pheromone::parse_target(target).ok()?;
        self.tabs
            .iter()
            .position(|t| {
                let hex: String = t.fingerprint.chars().filter(|c| !c.is_whitespace()).collect();
                t.alive
                    && matches!(t.body, Body::Bbs { .. })
                    && match &target {
                        Target::Fingerprint(id) => pheromone::parse_fingerprint(&t.fingerprint) == Some(*id),
                        Target::Handle { digits, .. } => hex.starts_with(digits.as_str()),
                        Target::Name(n) => t.peer.split('@').next() == Some(n.as_str()),
                        Target::Address(a) => t.peer == *a,
                    }
            })
            .map(|i| i + 1)
    }

    /// The node of the colony that `target` names: its name@digits, or
    /// its name when only one node has it.
    fn ant(&self, target: &str) -> Option<&Ant> {
        if let Some(a) = self.colony.iter().find(|a| a.handle == target) {
            return Some(a);
        }
        let mut named = self.colony.iter().filter(|a| a.name == target);
        match (named.next(), named.next()) {
            (Some(a), None) => Some(a),
            _ => None,
        }
    }

    /// Opens a chat with a node by name@digits or name. A node known to
    /// take no chats, such as a server without the interface, is not
    /// called at all.
    fn chat(&mut self, name: String) {
        if self.is_blocked(&name) {
            return;
        }
        match self.ant(&name) {
            Some(a) if !a.chat() && a.bbs() => self.flash(format!(
                "{name} takes no chats now, nobody is at its interface. Ctrl+B or /bbs {name} opens its {}",
                if a.program() { "room" } else { "BBS" }
            )),
            Some(a) if !a.chat() => {
                self.flash(format!("{name} takes no chats now, nobody is at its interface"))
            }
            Some(a) if !a.online => {
                self.open(name.clone(), Kind::Chat);
                self.flash(format!("{name} looks offline, trying anyway..."));
            }
            _ => self.open(name, Kind::Chat),
        }
    }

    /// Visits the room of a node by name@digits or name.
    fn visit(&mut self, name: String) {
        if self.is_blocked(&name) {
            return;
        }
        match self.ant(&name) {
            Some(a) if !a.online => {
                self.open(name.clone(), Kind::Bbs);
                self.flash(format!("{name} looks offline, trying anyway..."));
            }
            _ => self.open(name, Kind::Bbs),
        }
    }

    // ------------------------------------------------------------ marks

    /// Whether `target` is blocked, and says so: we do not call who may
    /// not call us.
    fn is_blocked(&mut self, target: &str) -> bool {
        let known = crate::marks::pick(target, &self.nodes()).map(|(fp, _)| fp);
        let blocked = known.is_ok_and(|fp| self.gate.blocked.has(&fp))
            || pheromone::parse_fingerprint(target).is_some() && self.gate.blocked.has(target);
        if blocked {
            self.flash(format!("{target} is blocked, /unblock {target} first"));
        }
        blocked
    }

    /// Fingerprint and name@digits of the nodes we see, in the colony and
    /// in the tabs.
    fn nodes(&self) -> Vec<(String, String)> {
        let mut v: Vec<_> = self.colony.iter().map(|a| (a.fingerprint.clone(), a.handle.clone())).collect();
        for t in &self.tabs {
            if !v.iter().any(|(fp, _)| *fp == t.fingerprint) {
                v.push((t.fingerprint.clone(), t.peer.clone()));
            }
        }
        v
    }

    /// Puts the star next to the selected node, or takes it away. The
    /// node moves in the list and the selection goes with it.
    fn favorite(&mut self) {
        let Some(a) = self.colony.get(self.home_sel).cloned() else { return };
        if self.gate.blocked.has(&a.fingerprint) {
            return self.flash(format!("{0} is blocked, /unblock {0} first", a.handle));
        }
        let on = !self.gate.favorites.has(&a.fingerprint);
        let saved = self.gate.favorites.set(&a.fingerprint, &a.handle, on);
        self.refresh();
        if let Some(i) = self.colony.iter().position(|b| b.fingerprint == a.fingerprint) {
            self.home_sel = i;
        }
        match saved {
            Err(e) => self.flash(format!("{}: {e:#}", a.handle)),
            Ok(()) if on => self.flash(format!("{STAR} {} is a favorite", a.handle)),
            Ok(()) => self.flash(format!("{} is no longer a favorite", a.handle)),
        }
    }

    /// Refuses every call and visit of a node from now on. What is open
    /// with it closes. It is not told.
    fn block(&mut self, target: &str) {
        let (fp, handle) = match crate::marks::pick_any(target, &self.nodes()) {
            Ok(found) => found,
            Err(e) => return self.flash(format!("{e:#}")),
        };
        let saved = self.gate.blocked.set(&fp, &handle, true);
        if !self.gate.blocked.has(&fp) {
            return self.flash(format!("{handle} not blocked: {:#}", saved.unwrap_err()));
        }
        let unstarred = self.gate.favorites.set(&fp, "", false);
        self.shut_out(&fp);
        match saved.and(unstarred) {
            Ok(()) => self.flash(format!(
                "{handle} is blocked, new ants wait {} minutes · /unblock lets it back",
                crate::gate::NEW_WAIT.as_secs() / 60
            )),
            Err(e) => self.flash(format!("{handle} is blocked, but {e:#}")),
        }
    }

    /// Closes what is open with a node just blocked. Who comes back with a
    /// new key waits, with everybody new.
    fn shut_out(&mut self, fp: &str) {
        let here: Vec<String> = self.nodes().into_iter().map(|(fp, _)| fp).collect();
        self.gate.shut_out(&self.node, self.room.as_ref(), fp, &here);
        let id = pheromone::parse_fingerprint(fp);
        let theirs = |key: &[u8; 32]| id.as_ref().is_some_and(|id| key[..16] == id[..]);
        self.invited.retain(|key, _| !theirs(key));
        while let Some(i) = self.tabs.iter().position(|t| theirs(&t.key)) {
            self.close(i);
        }
        self.refresh();
    }

    /// Lets a blocked node call and visit again. Without a target it lists
    /// the blocked ones.
    fn unblock(&mut self, target: &str) {
        let list = self.gate.blocked.all();
        if target.is_empty() {
            let names: Vec<_> = list.iter().map(|(_, n)| n.as_str()).collect();
            return self.flash(match names.as_slice() {
                [] => "nobody is blocked".into(),
                n => format!("blocked: {}", n.join("  ")),
            });
        }
        // The name it had then, or the one it has now.
        let found = crate::marks::pick(target, &list).or_else(|e| {
            crate::marks::pick(target, &self.nodes())
                .ok()
                .filter(|(fp, _)| self.gate.blocked.has(fp))
                .ok_or(e)
        });
        let (fp, handle) = match found {
            Ok(f) => f,
            Err(e) => return self.flash(format!("{e:#}")),
        };
        let saved = self.gate.blocked.set(&fp, "", false);
        if self.gate.blocked.is_empty() {
            self.gate.stop_holding();
        }
        self.refresh();
        match saved {
            Ok(()) => self.flash(format!("{handle} is no longer blocked")),
            Err(e) => self.flash(format!("{handle} is no longer blocked, but {e:#}")),
        }
    }

    fn add_tab(&mut self, conn: Session, kind: Kind, incoming: bool) {
        let id = self.next_id;
        self.next_id += 1;
        let peer = self.node.display(&conn.peer);
        let key = *conn.peer.key.as_bytes();
        // Only a room we visit names itself, never a chat.
        let peer_fingerprint = fingerprint(&conn.peer.key);
        let room_of = (kind == Kind::Bbs).then(|| peer_fingerprint.clone());
        // Our own chat calls ring first. Room visits and accepted calls
        // start at once.
        let accepted = kind != Kind::Chat || incoming;
        let Session { tx, mut rx, cipher, .. } = conn;
        let ui = Mutex::new(self.ui.clone());
        let name = peer.clone();
        let transfers = Transfers::new(tx.clone(), self.downloads.clone(), move |e| {
            let ui = ui.lock().unwrap();
            let line = |text: String| Ui::Line { tab: id, who: Who::Info, text };
            let _ = match e {
                FileEvent::Offered { id: fid, name: file, size } => {
                    ui.send(Ui::Offer { tab: id, id: fid, name: file, size })
                }
                FileEvent::Progress { name, sending, done, total, bps } => {
                    ui.send(Ui::Note { tab: id, text: progress_line(&name, sending, done, total, bps) })
                }
                FileEvent::Resumed { name, from, .. } => {
                    ui.send(line(format!("resuming {name} from {}", human(from))))
                }
                FileEvent::Received { name, path, size, secs } => ui.send(line(format!(
                    "{name} received, {} in {secs} s, SHA-256 ok, saved as {}",
                    human(size),
                    path.display()
                ))),
                FileEvent::Sent { name: file, size, secs } => {
                    ui.send(line(format!("{file} sent, {} in {secs} s, {name} confirmed it", human(size))))
                }
                FileEvent::Rejected { name: file } => ui.send(line(format!("{name} declined {file}"))),
                FileEvent::Failed { name, reason } => ui.send(line(format!("{name} failed: {reason}"))),
            };
        });

        // Both sides of a chat ping, rooms ping their visitors: a session
        // silent for SESSION_TIMEOUT lost its connection. The pings also
        // keep NAT mappings open. A ringing chat sends nothing, or the
        // other side would take it for a hang up.
        let pinging = Arc::new(AtomicBool::new(accepted && kind == Kind::Chat));
        let _ = rx.set_timeout(Some(SESSION_TIMEOUT));
        let (ping_tx, ping_run, ended) = (tx.clone(), Arc::clone(&pinging), Arc::new(AtomicBool::new(false)));
        let ping_ended = Arc::clone(&ended);
        if kind == Kind::Chat {
            std::thread::spawn(move || {
                while !ping_ended.load(Ordering::Relaxed) {
                    std::thread::sleep(SESSION_PING);
                    if ping_run.load(Ordering::Relaxed)
                        && !ping_ended.load(Ordering::Relaxed)
                        && ping_tx.send(&Msg::Ping).is_err()
                    {
                        break;
                    }
                }
            });
        }
        let (ui, t, tx_r) = (self.ui.clone(), Arc::clone(&transfers), tx.clone());
        std::thread::spawn(move || {
            let reason = loop {
                match rx.recv() {
                    Ok(m) if t.handle(&m) => {}
                    Ok(Msg::Chat(text)) => {
                        let _ = ui.send(Ui::Line { tab: id, who: Who::Peer, text: clean(&text) });
                    }
                    Ok(Msg::BbsOut(bytes)) => {
                        let _ = ui.send(Ui::Bbs { tab: id, bytes });
                    }
                    Ok(Msg::BbsChat) => {
                        let _ = ui.send(Ui::SysopChat { tab: id });
                    }
                    Ok(Msg::BbsTitle(title)) => {
                        if let Some(fp) = &room_of {
                            crate::titles::remember(fp, &title);
                        }
                    }
                    Ok(Msg::ChatAccept) => {
                        let _ = ui.send(Ui::Accepted { tab: id });
                    }
                    Ok(Msg::Ping) => {
                        let _ = tx_r.send(&Msg::Pong);
                    }
                    Ok(Msg::Close(r)) => break clean(&r),
                    Ok(_) => {}
                    Err(e) => break lost(&e),
                }
            };
            ended.store(true, Ordering::Relaxed);
            t.cancel_all();
            let _ = ui.send(Ui::Ended { tab: id, reason });
        });

        if kind == Kind::Bbs && self.fit.is_none() {
            self.fit = Some(crate::term::Fit::new(BBS_ROWS));
        }
        let body = match kind {
            Kind::Bbs => Body::Bbs { parser: Box::new(emulator()) },
            _ => Body::Chat { log: Vec::new(), input: Input::default(), scroll: 0 },
        };
        let mut tab = Tab {
            id,
            peer: peer.clone(),
            key,
            fingerprint: peer_fingerprint,
            accepted,
            body,
            tx,
            transfers,
            pinging,
            alive: true,
            unread: false,
            offers: 0,
            note: None,
        };
        if kind == Kind::Chat && incoming {
            tab.log(Who::Info, format!("Chat with {peer} open ({}). {CHAT_HELP}", cipher.name()));
        } else if kind == Kind::Chat {
            tab.log(
                Who::Info,
                format!("Ringing {peer} ({}), waiting for an answer. F12 gives up.", cipher.name()),
            );
            tab.note = Some(format!("ringing {peer}..."));
        }
        self.tabs.push(tab);
        let n = self.tabs.len();
        if incoming {
            self.flash(format!("chat with {peer} open: F{}", n + 1));
            self.tabs[n - 1].unread = true;
        } else {
            self.current = n;
        }
    }

    /// A chat request: ask the person, unless the doorbell refuses it. A
    /// visitor we invited after a page is let in at once.
    fn ring(&mut self, caller: Caller) {
        let key = *caller.peer().key.as_bytes();
        let now = Instant::now();
        let chatting =
            self.tabs.iter().any(|t| t.alive && t.key == key && matches!(t.body, Body::Chat { .. }));
        self.invited.retain(|_, until| *until > now);
        if !chatting && self.invited.remove(&key).is_some() {
            match caller {
                Caller::Conn(conn) => {
                    if conn.tx.send(&Msg::ChatAccept).is_ok() {
                        self.add_tab(*conn, Kind::Chat, true);
                    }
                }
                Caller::Ring(ring) => {
                    let ui = self.ui.clone();
                    std::thread::spawn(move || {
                        let _ = ui.send(match ring.accept() {
                            Ok(conn) => Ui::Opened { conn: Box::new(conn), kind: Kind::Chat, incoming: true },
                            Err(e) => Ui::Failed(format!("the invited visitor could not connect: {e:#}")),
                        });
                    });
                }
            }
            return;
        }
        if self.bell.ring(key, chatting, now).is_err() {
            // The caller only learns that we are not available.
            match caller {
                Caller::Conn(conn) => {
                    let _ = conn.tx.send(&Msg::Close(NOT_AVAILABLE.into()));
                }
                Caller::Ring(ring) => ring.decline(),
            }
            return;
        }
        let question = format!("{} wants to chat. Accept?", crate::chat::caller(&self.node, caller.peer()));
        let (answer, decided) = mpsc::channel();
        let gone = Arc::new(AtomicBool::new(false));
        let ring = Some(Ringing::new(&crate::chat::caller(&self.node, caller.peer()), Instant::now()));
        self.asks.push_back(Ask { question, answer, gone: Some(Arc::clone(&gone)), ring });
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let answer = match caller {
                Caller::Conn(conn) => wait_answer(*conn, &decided),
                Caller::Ring(ring) => wait_ring(*ring, &decided),
            };
            gone.store(true, Ordering::Relaxed);
            let _ = ui.send(Ui::Answered { key, answer });
        });
    }

    /// A visitor of our room paged us: offer to invite it to a chat. The
    /// invitation travels in its room session, so it reaches visitors
    /// behind NAT too. It calls us back and its call is let in.
    fn page(&mut self, page: Page) {
        let Page { from, key, text, invite } = page;
        let question = format!("{from} pages you: \"{}\". Invite to a chat?", clean(&text));
        let (answer, decided) = mpsc::channel();
        let ring = Some(Ringing::new(&from, Instant::now()));
        self.asks.push_back(Ask { ring, ..Ask::new(question, answer) });
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            if !decided.recv().unwrap_or(false) {
                return;
            }
            // Expect the call before the visitor can make it.
            let _ = ui.send(Ui::Invited { key });
            if invite.send(&Msg::BbsChat).is_err() {
                let _ = ui.send(Ui::Failed("the visitor already left the room".into()));
            }
        });
    }

    /// The bell and the window title for the calls waiting: whether to ring
    /// now and the title to set, if it changes. A call rings as long as a
    /// caller waits for an answer, then only its question stays.
    fn ringing(&mut self, now: Instant) -> (bool, Option<String>) {
        let active = self
            .asks
            .iter_mut()
            .filter_map(|a| a.ring.as_mut())
            .find(|r| now.saturating_duration_since(r.since) < pheromone::RING_TIMEOUT);
        let mut bell = false;
        let want = match active {
            Some(r) => {
                let due = strokes_by(now.saturating_duration_since(r.since));
                bell = due > r.rung;
                r.rung = due;
                Some(format!("\u{260E} {} is calling", r.who))
            }
            // Once we touched the title, it says antwire again.
            None => self.title.as_ref().map(|_| "antwire".to_string()),
        };
        let change = (want != self.title).then(|| want.clone()).flatten();
        self.title = want;
        (bell, change)
    }

    /// Drops questions that no longer matter. True when one went.
    fn prune_asks(&mut self) -> bool {
        let before = self.asks.len();
        self.asks.retain(|a| !a.gone.as_ref().is_some_and(|g| g.load(Ordering::Relaxed)));
        self.asks.len() != before
    }

    fn close_current(&mut self) {
        if self.current > 0 {
            self.close(self.current - 1);
        }
    }

    /// Closes `tabs[i]`. The tab on screen stays, unless it is that one.
    fn close(&mut self, i: usize) {
        let tab = self.tabs.remove(i);
        tab.transfers.cancel_all();
        tab.send(&Msg::Close("left".into()));
        if self.current > i + 1 {
            self.current -= 1;
        }
        self.current = self.current.min(self.tabs.len());
    }

    fn on_ui(&mut self, ev: Ui) {
        match ev {
            Ui::Opened { conn, kind, incoming } => self.add_tab(*conn, kind, incoming),
            Ui::Failed(e) => {
                // The reason stays in antwire.log, the status line forgets it.
                self.node.log(&e);
                self.flash(e)
            }
            Ui::Settled { target, kind } => self.connecting.retain(|(t, k)| !(*t == target && *k == kind)),
            Ui::Ask { question, answer } => self.asks.push_back(Ask::new(question, answer)),
            Ui::Ring(conn) => self.ring(Caller::Conn(conn)),
            Ui::Rang(ring) => self.ring(Caller::Ring(ring)),
            Ui::Calling { target, cancel } => {
                self.calling.retain(|(_, c)| Arc::strong_count(c) > 1);
                self.flash(format!("ringing {target}... Esc on home gives up"));
                self.calling.push((target, cancel));
            }
            Ui::Page(page) => self.page(page),
            Ui::Invited { key } => {
                self.invited.insert(key, Instant::now() + INVITE_TIME);
            }
            Ui::Answered { key, answer } => {
                self.bell.ended(key, &answer, Instant::now());
                match answer {
                    Answer::Accepted(conn) => {
                        self.node.remember_caller(&conn.peer);
                        self.add_tab(*conn, Kind::Chat, true);
                    }
                    Answer::Unanswered => self.flash("a chat request went unanswered"),
                    Answer::HungUp => self.flash("the caller hung up"),
                    Answer::Failed(e) => self.flash(format!("accepted, but {e}")),
                    Answer::Declined => {}
                }
            }
            Ui::Accepted { tab } => {
                if let Some(t) = self.tab_mut(tab) {
                    t.accepted = true;
                    t.pinging.store(true, Ordering::Relaxed);
                    t.note = None;
                    let peer = t.peer.clone();
                    t.log(Who::Info, format!("{peer} accepted. {CHAT_HELP}"));
                }
            }
            Ui::SysopChat { tab } => {
                let Some(host) = self.tab_mut(tab).map(|t| t.peer.clone()) else { return };
                if host.ends_with('?') {
                    // Opening by name would reach the real owner of the name.
                    return self.flash(format!("{host} invites you to chat, but its name is not verified"));
                }
                let (answer, decided) = mpsc::channel();
                let (node, ui, target) = (Arc::clone(&self.node), self.ui.clone(), host.clone());
                std::thread::spawn(move || {
                    if decided.recv().unwrap_or(false) {
                        connect(node, ui, target, Kind::Chat);
                    }
                });
                self.asks.push_back(Ask::new(
                    format!("The sysop of {host} invites you to chat. Open a chat?"),
                    answer,
                ));
            }
            Ui::Line { tab, who, text } => {
                let current = self.is_current(tab);
                if let Some(t) = self.tab_mut(tab) {
                    if matches!(t.body, Body::Bbs { .. }) {
                        t.note = Some(text);
                    } else {
                        t.log(who, text);
                        t.unread |= !current;
                    }
                }
            }
            Ui::Note { tab, text } => {
                if let Some(t) = self.tab_mut(tab) {
                    t.note = Some(text);
                }
            }
            Ui::Bbs { tab, bytes } => {
                if let Some(Tab { body: Body::Bbs { parser }, .. }) = self.tab_mut(tab) {
                    parser.process(&bytes);
                }
            }
            Ui::Ended { tab, reason } => {
                if let Some(t) = self.tab_mut(tab) {
                    let rang = !t.accepted;
                    t.alive = false;
                    t.accepted = true;
                    t.note = Some(format!("session closed: {reason} · F12 closes the tab"));
                    let peer = t.peer.clone();
                    if rang {
                        t.log(Who::Info, format!("{peer} did not take the chat: {reason}"));
                    } else {
                        t.log(Who::Info, format!("{peer} left: {reason}"));
                    }
                }
            }
            Ui::Offer { tab, id, name, size } => {
                let current = self.is_current(tab);
                let Some(t) = self.tab_mut(tab) else { return };
                if matches!(t.body, Body::Bbs { .. }) {
                    // A room offers a download: ask in the status line.
                    let (answer, decided) = mpsc::channel();
                    let transfers = Arc::clone(&t.transfers);
                    std::thread::spawn(move || {
                        let _ = if decided.recv().unwrap_or(false) {
                            transfers.accept(id)
                        } else {
                            transfers.reject(id)
                        };
                    });
                    self.asks.push_back(Ask::new(format!("Download {name} ({})?", human(size)), answer));
                } else {
                    let peer = t.peer.clone();
                    t.offers += 1;
                    t.unread |= !current;
                    t.log(
                        Who::Info,
                        format!("{peer} offers {name} ({}). Type /accept or /reject.", human(size)),
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------ keys

    fn on_key(&mut self, k: KeyEvent) {
        if let Some(Ask { answer, .. }) = self.asks.front() {
            let yes = match k.code {
                KeyCode::Char('y' | 'Y') => Some(true),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => Some(false),
                _ => None,
            };
            if let Some(yes) = yes {
                let _ = answer.send(yes);
                self.asks.pop_front();
            }
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.about {
            match k.code {
                KeyCode::Esc | KeyCode::Enter => self.about = false,
                KeyCode::Char('a') if ctrl => self.about = false,
                KeyCode::Char('q') if ctrl => self.quit = true,
                _ => {}
            }
            return;
        }
        match k.code {
            KeyCode::Char('a') if ctrl => return self.about = true,
            KeyCode::F(1) => return self.current = 0,
            KeyCode::F(n @ 2..=9) if (n as usize - 1) <= self.tabs.len() => {
                return self.current = n as usize - 1;
            }
            KeyCode::F(12) => return self.close_current(),
            KeyCode::Char('w') if ctrl => return self.close_current(),
            KeyCode::Char('q') if ctrl => return self.quit = true,
            KeyCode::Char('n') if ctrl => return self.current = (self.current + 1) % (self.tabs.len() + 1),
            KeyCode::Char('p') if ctrl => {
                return self.current = (self.current + self.tabs.len()) % (self.tabs.len() + 1);
            }
            _ => {}
        }
        if self.current == 0 {
            return self.home_key(k);
        }
        let idx = self.current - 1;
        if let Some(t) = self.tabs.get_mut(idx) {
            t.unread = false;
        }
        let is_bbs = matches!(self.tabs[idx].body, Body::Bbs { .. });
        if is_bbs && ctrl && k.code == KeyCode::Char('c') {
            let host = self.tabs[idx].peer.clone();
            return self.chat(host);
        }
        if is_bbs {
            if let Some(name) = key_name(k.code, k.modifiers) {
                self.tabs[idx].send(&Msg::BbsKey(name));
            }
            return;
        }
        let line = match &mut self.tabs[idx].body {
            Body::Chat { input, scroll, log } => match k.code {
                KeyCode::PageUp => {
                    *scroll = (*scroll + 10).min(log.len());
                    None
                }
                KeyCode::PageDown => {
                    *scroll = scroll.saturating_sub(10);
                    None
                }
                KeyCode::Char('@') if !ctrl => {
                    if let Some(many) = input.at(&self.colony) {
                        self.flash = Some((many, Instant::now()));
                    }
                    None
                }
                _ => input.key(&k),
            },
            Body::Bbs { .. } => None,
        };
        if let Some(line) = line {
            self.chat_line(idx, line);
        }
    }

    fn chat_line(&mut self, idx: usize, line: String) {
        let trimmed = line.trim().to_string();
        let (cmd, rest) = trimmed.split_once(' ').unwrap_or((&trimmed, ""));
        let tab = &mut self.tabs[idx];
        match cmd {
            "" => {}
            "/close" => self.close_current(),
            // Alone it means the node of this tab.
            "/block" if rest.is_empty() => {
                let fp = tab.fingerprint.clone();
                self.block(&fp);
            }
            // Opening sessions works from any tab.
            "/chat" | "/connect" | "/bbs" | "/block" | "/unblock" | "/quit" | "/exit" => {
                self.home_command(&trimmed)
            }
            "/help" | "/?" => tab.log(Who::Info, CHAT_HELP.into()),
            _ if !tab.accepted => {
                let peer = tab.peer.clone();
                tab.log(Who::Info, format!("{peer} has not accepted yet. F12 gives up."));
            }
            "/cancel" => tab.transfers.cancel_all(),
            "/send" if !rest.is_empty() => {
                let paths = typed_paths(rest);
                self.offer(idx, paths);
            }
            "/accept" | "/reject" => {
                let pending = tab.transfers.pending();
                if pending.is_empty() {
                    tab.log(Who::Info, "nothing is waiting".into());
                }
                for (id, file, size) in pending {
                    let r =
                        if cmd == "/accept" { tab.transfers.accept(id) } else { tab.transfers.reject(id) };
                    let text = match r {
                        Ok(()) if cmd == "/accept" => format!("receiving {file} ({})", human(size)),
                        Ok(()) => format!("declined {file}"),
                        Err(e) => format!("{file}: {e:#}"),
                    };
                    tab.log(Who::Info, text);
                }
                tab.offers = 0;
            }
            _ => match dropped_files(&line) {
                Some(paths) => self.offer(idx, paths),
                None => {
                    if tab.send(&Msg::Chat(line.clone())) {
                        tab.log(Who::Me, line);
                    } else {
                        tab.log(Who::Info, "the session is closed".into());
                    }
                }
            },
        }
    }

    fn offer(&mut self, idx: usize, paths: Vec<std::path::PathBuf>) {
        let tab = &mut self.tabs[idx];
        if !tab.accepted {
            let peer = tab.peer.clone();
            return tab.log(Who::Info, format!("{peer} has not accepted yet: no files before that."));
        }
        for p in paths {
            let text = match tab.transfers.offer(&p, None) {
                Ok(_) => format!("offering {}", p.display()),
                Err(e) => format!("cannot send: {e:#}"),
            };
            tab.log(Who::Info, text);
        }
    }

    fn on_paste(&mut self, text: String) {
        if self.current == 0 {
            return self.home_input.insert(&text);
        }
        let idx = self.current - 1;
        match &mut self.tabs[idx].body {
            Body::Bbs { .. } => {
                for c in text.chars().filter(|c| !c.is_control()).take(1000) {
                    self.tabs[idx].send(&Msg::BbsKey(c.to_string()));
                }
            }
            Body::Chat { input, .. } => match dropped_files(&text) {
                // A file dropped on the window arrives as a paste.
                Some(paths) if input.is_empty() => self.offer(idx, paths),
                _ => input.insert(&text),
            },
        }
    }

    fn home_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let selected = self.colony.get(self.home_sel).cloned();
        match k.code {
            KeyCode::Esc if !self.calling.is_empty() => {
                for (_, c) in self.calling.drain(..) {
                    c.store(true, Ordering::Relaxed);
                }
                self.flash("gave up calling");
            }
            KeyCode::Up => self.home_sel = self.home_sel.saturating_sub(1),
            KeyCode::Down => self.home_sel = (self.home_sel + 1).min(self.colony.len().saturating_sub(1)),
            KeyCode::Char('b') if ctrl => match selected {
                Some(a) if a.bbs() => self.visit(a.handle),
                Some(a) => self.flash(format!("{} has no BBS or room", a.handle)),
                None => {}
            },
            KeyCode::Char('c') if ctrl => {
                if let Some(a) = selected {
                    self.chat(a.handle);
                }
            }
            // A node with a room opens it, chat and files are one Ctrl+C
            // away. Without a room Enter opens the chat.
            KeyCode::Enter if self.home_input.is_empty() => match selected {
                Some(a) if a.bbs() => self.visit(a.handle),
                Some(a) => self.chat(a.handle),
                None => {}
            },
            KeyCode::Char(' ') if self.home_input.is_empty() => self.favorite(),
            KeyCode::Char('@') if !ctrl => {
                if let Some(many) = self.home_input.at(&self.colony) {
                    self.flash(many);
                }
            }
            _ => {
                if let Some(line) = self.home_input.key(&k) {
                    self.home_command(line.trim());
                }
            }
        }
    }

    fn home_command(&mut self, line: &str) {
        let (cmd, arg) = line.split_once(' ').map(|(c, a)| (c, a.trim())).unwrap_or((line, ""));
        match (cmd, arg) {
            ("/chat", t) if !t.is_empty() => self.chat(t.to_string()),
            ("/connect", t) if !t.is_empty() => self.open(t.to_string(), Kind::Chat),
            ("/bbs", t) if !t.is_empty() => self.visit(t.to_string()),
            ("/nick", n) if !n.is_empty() => self.nick(n),
            ("/block", t) if !t.is_empty() => self.block(t),
            ("/unblock", t) => self.unblock(t),
            ("/quit" | "/exit", _) => self.quit = true,
            ("/help" | "/?", _) => self.flash(HOME_HELP),
            ("", _) => {}
            _ => self.flash(HOME_HELP),
        }
    }

    /// Changes this node's name now and in antwire.ini, at most once a
    /// minute: the colony takes one record a minute from a node.
    fn nick(&mut self, name: &str) {
        let name = name.to_ascii_lowercase();
        if let Some(at) = self.nicked
            && at.elapsed() < NICK_GAP
        {
            let wait = (NICK_GAP - at.elapsed()).as_secs() + 1;
            return self.flash(format!("one name change a minute, try again in {wait} s"));
        }
        if let Err(e) = self.node.set_name(&name) {
            return self.flash(format!("{e:#}"));
        }
        if let Some(path) = &self.config
            && let Err(e) = crate::config::set_name(path, &name)
        {
            return self.flash(format!("now {}, but {e:#}", self.node.handle()));
        }
        self.nicked = Some(Instant::now());
        self.flash(format!("you are now {}", self.node.handle()));
    }

    // ------------------------------------------------------------ drawing

    fn draw(&self) -> Result<()> {
        let (w, h) = terminal::size()?;
        let (w, h) = (w as usize, h as usize);
        if h < 6 || w < 20 {
            return Ok(());
        }
        let mut out = std::io::stdout().lock();
        queue!(out, cursor::Hide, SetAttribute(Attribute::Reset))?;

        // Tab bar.
        queue!(out, cursor::MoveTo(0, 0))?;
        let mut used = 0;
        let labels = std::iter::once(" F1 home ".to_string())
            .chain(self.tabs.iter().enumerate().map(|(i, t)| t.label(i + 2)));
        for (i, label) in labels.enumerate() {
            let lw = label.width();
            if used + lw + 1 > w {
                break;
            }
            let (fg, bg) =
                if i == self.current { (Color::Black, ORANGE) } else { (Color::Grey, Color::Reset) };
            queue!(
                out,
                SetForegroundColor(fg),
                SetBackgroundColor(bg),
                Print(&label),
                ResetColor,
                Print("│")
            )?;
            used += lw + 1;
        }
        queue!(out, Print(" ".repeat(w - used)))?;
        queue!(
            out,
            cursor::MoveTo(0, 1),
            SetForegroundColor(Color::DarkGrey),
            Print("─".repeat(w)),
            ResetColor
        )?;

        let body_top = 2;
        let cursor_at = if self.current == 0 {
            self.draw_home(&mut out, w, h, body_top)?
        } else {
            let tab = &self.tabs[self.current - 1];
            match &tab.body {
                Body::Chat { log, input, scroll } => {
                    self.draw_chat(&mut out, w, h, body_top, tab, log, input, *scroll)?
                }
                Body::Bbs { parser } => draw_bbs(&mut out, w, h, body_top, parser.screen(), tab.alive)?,
            }
        };

        if self.about {
            draw_about(&mut out, w, h)?;
        }

        // Status line: question, then flash, then tab note, then node status.
        let flash = self.flash.as_ref().filter(|(_, at)| at.elapsed() < FLASH_TIME).map(|(t, _)| t.as_str());
        let note = (self.current > 0).then(|| self.tabs[self.current - 1].note.as_deref()).flatten();
        let mut light = None;
        let (text, bg) = if let Some(Ask { question: q, .. }) = self.asks.front() {
            (format!(" {q} [y/n]"), Color::Yellow)
        } else if let Some(f) = flash {
            (format!(" {f}"), ORANGE)
        } else if let Some(s) = (self.current > 0
            && matches!(self.tabs[self.current - 1].body, Body::Bbs { .. }))
        .then(|| crate::term::too_small(BBS_ROWS))
        .flatten()
        {
            (format!(" {s}"), ORANGE)
        } else if let Some(n) = note {
            (format!(" {n}"), Color::Grey)
        } else {
            light = Some(reach_light(self.reach));
            let me = self.node.handle();
            let country = if self.node.country().is_empty() { "--" } else { self.node.country() };
            (format!(" {me} · {country} · {}", self.status), Color::DarkGrey)
        };
        queue!(out, cursor::MoveTo(0, h as u16 - 1), SetBackgroundColor(bg))?;
        let mut w = w;
        if let Some(color) = light {
            queue!(out, SetForegroundColor(color), Print(" ●"))?;
            w = w.saturating_sub(2);
        }
        queue!(out, SetForegroundColor(Color::Black), Print(fit(&clean(&text), w)), ResetColor)?;
        if let Some((x, y)) = cursor_at
            && self.asks.is_empty()
            && !self.about
        {
            queue!(out, cursor::MoveTo(x, y), cursor::Show)?;
        }
        out.flush()?;
        Ok(())
    }

    /// How full the colony is, and a warning when it let us out.
    fn colony_line(&self) -> (String, Color, bool) {
        let (active, max) = self.node.colony_size();
        if self.node.shut_out() {
            (format!(" colony {active}/{max} · the colony is full, waiting for a seat"), ORANGE, false)
        } else {
            (format!(" colony {active}/{max}"), Color::DarkGrey, false)
        }
    }

    fn draw_home(&self, out: &mut impl Write, w: usize, h: usize, top: usize) -> Result<Option<(u16, u16)>> {
        let rows = h - top - 2;
        let mut lines: Vec<(String, Color, bool)> = vec![
            (
                format!(
                    " {} · fingerprint {} · antwire {}",
                    self.node.handle(),
                    self.node.fingerprint(),
                    env!("CARGO_PKG_VERSION"),
                ),
                Color::White,
                false,
            ),
            self.colony_line(),
        ];
        if self.colony.is_empty() {
            lines.push((" No ants known yet. They appear as gossip arrives.".into(), Color::DarkGrey, false));
        }
        let list_start = lines.len();
        for (i, a) in self.colony.iter().enumerate() {
            let grey = !a.online || self.gate.blocked.has(&a.fingerprint);
            let color = if grey { Color::DarkGrey } else { Color::Reset };
            lines.push((ant_line(a, &self.gate), color, i == self.home_sel));
        }
        lines.push((String::new(), Color::Reset, false));
        lines.push((format!(" {HINTS}"), Color::DarkGrey, false));
        // Keep the selection visible.
        let sel_line = list_start + self.home_sel;
        let skip = sel_line.saturating_sub(rows.saturating_sub(3));
        for r in 0..rows {
            queue!(out, cursor::MoveTo(0, (top + r) as u16))?;
            match lines.get(skip + r) {
                Some((text, color, selected)) => {
                    let (fg, bg) =
                        if *selected { (Color::Black, Color::White) } else { (*color, Color::Reset) };
                    queue!(out, SetForegroundColor(fg), SetBackgroundColor(bg), Print(fit(text, w)),)?;
                    let ant = (skip + r).checked_sub(list_start).and_then(|i| self.colony.get(i));
                    for (x, part, color) in ant.map(|a| ant_accents(a, &self.gate)).unwrap_or_default() {
                        if x + part.width() <= w {
                            queue!(
                                out,
                                cursor::MoveTo(x as u16, (top + r) as u16),
                                SetForegroundColor(color),
                                Print(part)
                            )?;
                        }
                    }
                    queue!(out, ResetColor)?;
                }
                None => queue!(out, Print(" ".repeat(w)))?,
            }
        }
        Ok(Some(draw_input(out, w, h, &self.home_input)?))
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_chat(
        &self,
        out: &mut impl Write,
        w: usize,
        h: usize,
        top: usize,
        tab: &Tab,
        log: &[(Who, String)],
        input: &Input,
        scroll: usize,
    ) -> Result<Option<(u16, u16)>> {
        let rows = h - top - 2;
        let mut lines: Vec<(Who, String)> = Vec::new();
        let end = log.len().saturating_sub(scroll);
        // Only wrap what can be seen.
        for (who, text) in log[..end].iter().rev() {
            let prefix = match who {
                Who::Me => "you> ".to_string(),
                Who::Peer => format!("{}> ", tab.peer),
                Who::Info => "*** ".to_string(),
            };
            let mut wrapped = wrap(&format!("{prefix}{text}"), w);
            wrapped.reverse();
            lines.extend(wrapped.into_iter().map(|l| (*who, l)));
            if lines.len() >= rows {
                break;
            }
        }
        lines.truncate(rows);
        lines.reverse();
        let pad = rows - lines.len();
        for r in 0..rows {
            queue!(out, cursor::MoveTo(0, (top + r) as u16))?;
            match r.checked_sub(pad).and_then(|i| lines.get(i)) {
                Some((who, text)) => {
                    let color = match who {
                        Who::Me => ORANGE,
                        Who::Peer => Color::Yellow,
                        Who::Info => Color::DarkGrey,
                    };
                    queue!(out, SetForegroundColor(color), Print(fit(text, w)), ResetColor)?;
                }
                None => queue!(out, Print(" ".repeat(w)))?,
            }
        }
        Ok(Some(draw_input(out, w, h, input)?))
    }
}

/// A node in the lists: country, star, name, what it offers and its state.
pub fn ant_line(a: &Ant, gate: &Gate) -> String {
    let country = if a.country.is_empty() { "--" } else { &a.country };
    let star = if gate.favorites.has(&a.fingerprint) { STAR } else { " " };
    let chat = if a.chat() { "chat" } else { "" };
    let state = match a.online {
        _ if gate.blocked.has(&a.fingerprint) => "blocked",
        true => "",
        false => "offline",
    };
    let title = if a.bbs() { crate::titles::of(&a.fingerprint) } else { String::new() };
    format!(" {country} {star} {:<22} {:<4} {chat:<5} {state:<7} {title}", a.handle, hosts(a))
}

/// The parts of `ant_line` in a color of their own, with their column: the
/// star in blue and the digits of the name in grey, so the name stands out.
fn ant_accents(a: &Ant, gate: &Gate) -> Vec<(usize, String, Color)> {
    let star = if a.country.is_empty() { 4 } else { a.country.width() + 2 };
    let name = star + 2;
    let mut v = Vec::new();
    if gate.favorites.has(&a.fingerprint) {
        v.push((star, STAR.to_string(), Color::Blue));
    }
    if let Some(at) = a.handle.find('@') {
        v.push((name + a.handle[..at].width(), a.handle[at..].to_string(), Color::DarkGrey));
    }
    v
}

fn draw_input(out: &mut impl Write, w: usize, h: usize, input: &Input) -> Result<(u16, u16)> {
    let (text, col) = input.view(w.saturating_sub(3));
    queue!(
        out,
        cursor::MoveTo(0, h as u16 - 2),
        SetForegroundColor(ORANGE),
        Print("> "),
        ResetColor,
        Print(fit(&text, w - 2))
    )?;
    Ok(((col + 2) as u16, h as u16 - 2))
}

/// The about window, a box in the middle of the screen over the tab.
fn draw_about(out: &mut impl Write, w: usize, h: usize) -> Result<()> {
    let version = format!("antwire {}", env!("CARGO_PKG_VERSION"));
    let lines = [
        ("", Color::Reset),
        (version.as_str(), ORANGE),
        ("a small post-quantum encrypted network", Color::Grey),
        ("for chat, files and BBS rooms", Color::Grey),
        ("", Color::Reset),
        (crate::COPYRIGHT, Color::White),
        ("Proprietary, all rights reserved", Color::Grey),
        ("https://antwire.flare.it", Color::Cyan),
        ("", Color::Reset),
        ("Esc closes", Color::DarkGrey),
    ];
    let inner = lines.iter().map(|(t, _)| t.width()).max().unwrap_or(0) + 4;
    let bw = (inner + 2).min(w);
    let inner = bw.saturating_sub(2);
    let bh = (lines.len() + 2).min(h.saturating_sub(3));
    let x = (w - bw) / 2;
    let y = 2 + (h.saturating_sub(3) - bh) / 2;
    let border = |left: &str, right: &str| format!("{left}{}{right}", "─".repeat(inner));
    queue!(
        out,
        cursor::MoveTo(x as u16, y as u16),
        SetForegroundColor(ORANGE),
        SetBackgroundColor(Color::Black),
        Print(border("┌", "┐")),
        ResetColor
    )?;
    for (i, (text, color)) in lines.iter().take(bh.saturating_sub(2)).enumerate() {
        let text = fit(text, inner);
        let pad = inner.saturating_sub(text.trim_end().width()) / 2;
        queue!(
            out,
            cursor::MoveTo(x as u16, (y + 1 + i) as u16),
            SetForegroundColor(ORANGE),
            SetBackgroundColor(Color::Black),
            Print("│"),
            SetForegroundColor(*color),
            Print(fit(&format!("{}{}", " ".repeat(pad), text.trim_end()), inner)),
            SetForegroundColor(ORANGE),
            Print("│"),
            ResetColor
        )?;
    }
    queue!(
        out,
        cursor::MoveTo(x as u16, (y + bh - 1) as u16),
        SetForegroundColor(ORANGE),
        SetBackgroundColor(Color::Black),
        Print(border("└", "┘")),
        ResetColor
    )?;
    Ok(())
}

/// The room's virtual screen, clipped to the window, never raw escapes.
fn draw_bbs(
    out: &mut impl Write,
    w: usize,
    h: usize,
    top: usize,
    screen: &vt100::Screen,
    alive: bool,
) -> Result<Option<(u16, u16)>> {
    let rows = h - top - 1;
    for r in 0..rows {
        queue!(out, cursor::MoveTo(0, (top + r) as u16))?;
        let mut used = 0;
        if r < ROWS as usize {
            let mut current: Option<(Color, Color)> = None;
            let mut run = String::new();
            let mut col = 0;
            while col < COLS && (col as usize) < w {
                let Some(cell) = screen.cell(r as u16, col) else { break };
                if cell.is_wide_continuation() {
                    col += 1;
                    continue;
                }
                let (mut fg, mut bg) = (
                    crate::term::color(cell.fgcolor(), cell.bold()),
                    crate::term::color(cell.bgcolor(), false),
                );
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if current != Some((fg, bg)) {
                    queue!(
                        out,
                        Print(std::mem::take(&mut run)),
                        SetForegroundColor(fg),
                        SetBackgroundColor(bg)
                    )?;
                    current = Some((fg, bg));
                }
                let text: String = cell.contents().chars().filter(|c| !c.is_control()).collect();
                run.push_str(if text.is_empty() { " " } else { &text });
                let cw = if cell.is_wide() { 2 } else { 1 };
                col += cw;
                used += cw as usize;
            }
            queue!(out, Print(run), ResetColor)?;
        }
        queue!(out, Print(" ".repeat(w.saturating_sub(used))))?;
    }
    if alive && !screen.hide_cursor() {
        let (r, c) = screen.cursor_position();
        if (c as usize) < w && (r as usize) < rows {
            return Ok(Some((c, (top as u16) + r)));
        }
    }
    Ok(None)
}

/// The light of the old peer-to-peer networks: green when others reach
/// us directly, yellow through our routers, grey not yet.
fn reach_light(r: Reach) -> Color {
    match r {
        Reach::Direct => Color::Green,
        Reach::ThroughRouters => Color::Yellow,
        Reach::NotYet => Color::Grey,
    }
}

/// What a node hosts, as the lists show it: BBS, ROOM or nothing.
pub fn hosts(a: &Ant) -> &'static str {
    match (a.bbs(), a.program()) {
        (false, _) => "",
        (true, false) => "BBS",
        (true, true) => "ROOM",
    }
}

/// Someone who wants to chat with us.
enum Caller {
    /// Connected to our address already (`/connect`).
    Conn(Box<Session>),
    /// Rang by name: nothing connected yet.
    Ring(Box<Ring>),
}

impl Caller {
    fn peer(&self) -> &Peer {
        match self {
            Caller::Conn(c) => &c.peer,
            Caller::Ring(r) => &r.peer,
        }
    }
}

/// Why a session ended on an error, in words.
fn lost(e: &anyhow::Error) -> String {
    let silent = e
        .chain()
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .any(|io| matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
    if silent {
        format!("nothing heard for {} s, the connection was lost", SESSION_TIMEOUT.as_secs())
    } else if e
        .chain()
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .any(|io| io.kind() == std::io::ErrorKind::UnexpectedEof)
    {
        "the connection was closed".into()
    } else {
        format!("{e:#}")
    }
}

/// Connects in the background. First contacts by address are asked about
/// in the status line.
fn connect(node: Arc<Node>, ui: Sender<Ui>, target: String, kind: Kind) {
    std::thread::spawn(move || {
        let ask_ui = ui.clone();
        let confirm = move |peer: &Peer| {
            let (answer, decided) = mpsc::channel();
            let question = format!(
                "First contact with {}, fingerprint {}. Compare it, then trust?",
                clean(&pheromone::handle(&peer.name, peer.key.as_bytes())),
                fingerprint(&peer.key)
            );
            let _ = ask_ui.send(Ui::Ask { question, answer });
            decided.recv().unwrap_or(false)
        };
        let cancel = Arc::new(AtomicBool::new(false));
        if !matches!(pheromone::parse_target(&target), Ok(pheromone::Target::Address(_)) | Err(_)) {
            let _ = ui.send(Ui::Calling { target: target.clone(), cancel: Arc::clone(&cancel) });
        }
        let msg = match crate::proto::open_until(&node, &target, kind, confirm, &cancel) {
            Ok(conn) => Ui::Opened { conn: Box::new(conn), kind, incoming: false },
            Err(_) if cancel.load(Ordering::Relaxed) => Ui::Failed(format!("stopped calling {target}")),
            Err(e) => Ui::Failed(format!("{target}: {e:#}")),
        };
        let _ = ui.send(msg);
        let _ = ui.send(Ui::Settled { target, kind });
    });
}

struct Guard;

/// Saves and restores the window title, where the terminal can. The others
/// ignore both.
const TITLE_PUSH: &str = "\x1b[22;0t";
const TITLE_POP: &str = "\x1b[23;0t";

impl Guard {
    fn new() -> Result<Guard> {
        crate::log::screen_taken();
        terminal::enable_raw_mode()?;
        execute!(std::io::stdout(), terminal::EnterAlternateScreen, EnableBracketedPaste, cursor::Hide)?;
        // Keep the window title on the terminal's stack, a call may change it.
        execute!(std::io::stdout(), Print(TITLE_PUSH))?;
        Ok(Guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = execute!(
            std::io::stdout(),
            ResetColor,
            DisableBracketedPaste,
            cursor::Show,
            Print(TITLE_POP),
            terminal::LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

/// Sessions others open and pages from our room, as events for the
/// interface. Chats ring, room visitors are hosted.
fn take_sessions(
    node: &Arc<Node>,
    calls: crate::proto::Calls,
    room: Option<Arc<Room>>,
    gate: &Arc<Gate>,
    ui: &Sender<Ui>,
) {
    if let Some(r) = &room {
        r.set_sysop_here(true);
        let (to, pages) = mpsc::channel();
        r.on_page(to);
        let ui = ui.clone();
        std::thread::spawn(move || {
            for p in pages {
                if ui.send(Ui::Page(p)).is_err() {
                    break;
                }
            }
        });
    }
    let (ui, n) = (ui.clone(), Arc::clone(node));
    let (node, gate) = (Arc::clone(node), Arc::clone(gate));
    let take: crate::proto::Take = Arc::new(move |call| match call {
        Incoming::Ring(r) => {
            let _ = ui.send(Ui::Rang(Box::new(r)));
        }
        Incoming::Session(s) if s.kind == Kind::Chat => {
            let _ = ui.send(Ui::Ring(Box::new(s)));
        }
        other => crate::chat::serve_other(&n, room.as_ref(), other),
    });
    std::thread::spawn(move || crate::proto::answer(&node, calls, &gate, take));
}

/// Runs the interface until Ctrl+Q, /quit or /exit.
pub fn run(
    node: Arc<Node>,
    sessions: crate::proto::Calls,
    room: Option<Arc<Room>>,
    downloads: PathBuf,
    config: PathBuf,
    gate: Arc<Gate>,
) -> Result<()> {
    let (ui_tx, ui_rx) = mpsc::channel();
    crate::proto::set_chats(&node, true);
    take_sessions(&node, sessions, room.clone(), &gate, &ui_tx);

    let mut app = App::new(node, ui_tx, downloads);
    app.config = Some(config);
    (app.gate, app.room) = (gate, room);
    app.refresh();
    let _guard = Guard::new()?;
    execute!(std::io::stdout(), terminal::Clear(terminal::ClearType::All))?;
    let mut dirty = true;
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    while !app.quit {
        while let Ok(ev) = ui_rx.try_recv() {
            app.on_ui(ev);
            dirty = true;
        }
        dirty |= app.prune_asks();
        if app.refreshed.elapsed() > Duration::from_secs(3) {
            for fp in app.gate.follow() {
                app.shut_out(&fp);
            }
            app.refresh();
            dirty = true;
        }
        if app.flash.as_ref().is_some_and(|(_, at)| at.elapsed() >= FLASH_TIME) {
            app.flash = None;
            dirty = true;
        }
        let (bell, title) = app.ringing(Instant::now());
        if bell || title.is_some() {
            let mut out = std::io::stdout();
            if bell {
                queue!(out, Print('\u{7}'))?;
            }
            if let Some(t) = title {
                queue!(out, terminal::SetTitle(t))?;
            }
            out.flush()?;
        }
        if dirty && last_draw.elapsed() >= Duration::from_millis(30) {
            app.draw()?;
            dirty = false;
            last_draw = Instant::now();
        }
        if event::poll(Duration::from_millis(30))? {
            match event::read()? {
                // Windows also reports releases, only presses count.
                Event::Key(k) if k.kind != KeyEventKind::Release => app.on_key(k),
                Event::Paste(text) => app.on_paste(text),
                Event::Resize(..) => execute!(std::io::stdout(), terminal::Clear(terminal::ClearType::All))?,
                _ => {}
            }
            dirty = true;
        }
    }
    for t in &app.tabs {
        t.transfers.cancel_all();
        t.send(&Msg::Close("left".into()));
    }
    drop(_guard);
    app.node.goodbye(GOODBYE_WAIT);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    /// Feeds interface events until `ok` holds.
    fn pump(app: &mut App, rx: &mpsc::Receiver<Ui>, what: &str, ok: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !ok(app) {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
                app.on_ui(ev);
            }
            app.prune_asks();
        }
    }

    /// Whether a tab's peer, shown as name@digits, has the name `name`.
    fn named(peer: &str, name: &str) -> bool {
        peer.split('@').next() == Some(name)
    }

    fn asking(app: &App, part: &str) -> bool {
        app.asks.iter().any(|a| a.question.contains(part))
    }

    /// Enter pressed twice on a room while it connects, and once more
    /// after it opened, makes one visit: the host counts one visitor and
    /// the visitor has one tab, shown again by the last Enter.
    #[test]
    fn a_room_is_visited_once() {
        use pheromone::Mode;
        use pheromone::testing::{node, node_flags};
        let dir = std::env::temp_dir().join(format!("antwire-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = crate::bbs::tests::TestRoom(dir.clone());
        std::fs::write(dir.join("main.rhai"), r#"fn main() { print("welcome"); loop { key(); } }"#).unwrap();
        let (host, host_sessions) = node_flags("roomhost", Mode::Direct, None, crate::proto::FLAG_BBS);
        let (guest, _g) = node("roomguest", Mode::Direct, Some(host.port()));
        guest.tick();
        let room = Room::open(&dir).unwrap();
        let (host_ui, _host_rx) = mpsc::channel();
        take_sessions(&host, host_sessions, Some(Arc::clone(&room)), &Arc::default(), &host_ui);

        let (ui_tx, ui_rx) = mpsc::channel();
        let mut app = App::new(guest, ui_tx, std::env::temp_dir());
        app.open("roomhost".into(), Kind::Bbs);
        app.open("roomhost".into(), Kind::Bbs);
        assert_eq!(app.connecting.len(), 1);
        assert!(app.flash.as_ref().is_some_and(|(t, _)| t.contains("still connecting")), "{:?}", app.flash);
        pump(&mut app, &ui_rx, "the room never opened", |a| a.tabs.len() == 1 && a.connecting.is_empty());

        app.current = 0;
        app.open("roomhost".into(), Kind::Bbs);
        assert_eq!(app.current, 1);
        assert!(app.connecting.is_empty());
        assert!(
            app.flash.as_ref().is_some_and(|(t, _)| t.contains("already in the room")),
            "{:?}",
            app.flash
        );
        // By fingerprint too.
        let fp = app.tabs[0].fingerprint.clone();
        app.current = 0;
        app.open(fp, Kind::Bbs);
        assert_eq!((app.current, app.connecting.len()), (1, 0));

        // Late events would add a second visit: wait, then count.
        std::thread::sleep(Duration::from_millis(300));
        while let Ok(ev) = ui_rx.try_recv() {
            app.on_ui(ev);
        }
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(room.visitors(), 1);
    }

    /// A connection that fails frees its target: Enter can try again.
    #[test]
    fn a_failed_visit_can_be_tried_again() {
        use pheromone::Mode;
        use pheromone::testing::node;
        let (me, _m) = node("lonelyguest", Mode::Direct, None);
        let (ui_tx, ui_rx) = mpsc::channel();
        let mut app = App::new(me, ui_tx, std::env::temp_dir());
        app.open("nobody-here".into(), Kind::Bbs);
        pump(&mut app, &ui_rx, "the failure never came", |a| a.connecting.is_empty());
        app.open("nobody-here".into(), Kind::Bbs);
        assert_eq!(app.connecting.len(), 1);
    }

    #[test]
    fn the_bell_rings_twice_every_few_seconds() {
        let ms = Duration::from_millis;
        assert_eq!(strokes_by(ms(0)), 1);
        assert_eq!(strokes_by(RING_GAP - ms(1)), 1);
        assert_eq!(strokes_by(RING_GAP), 2);
        assert_eq!(strokes_by(RING_EVERY - ms(1)), 2);
        assert_eq!(strokes_by(RING_EVERY), 3);
        assert_eq!(strokes_by(RING_EVERY + RING_GAP), 4);
        assert_eq!(strokes_by(Duration::MAX), u32::MAX);
    }

    /// A call rings with the bell and names the caller in the window title
    /// until it is answered, then the title says antwire again. A call that
    /// waits longer than a caller can stops ringing. Questions that are not
    /// calls never ring.
    #[test]
    fn a_call_rings_the_bell_and_names_the_caller() {
        use pheromone::Mode;
        use pheromone::testing::node;
        let (me, _s) = node("callee", Mode::Direct, None);
        let (ui_tx, _ui_rx) = mpsc::channel();
        let mut app = App::new(me, ui_tx, std::env::temp_dir());
        let t0 = Instant::now();

        // A plain question touches nothing.
        let (answer, _decided) = mpsc::channel();
        app.asks.push_back(Ask::new("download a.txt?".into(), answer));
        assert_eq!(app.ringing(t0), (false, None));
        app.asks.clear();

        let (answer, _decided) = mpsc::channel();
        let ring = Some(Ringing::new("giulia\x1b]2;evil\x07", t0));
        app.asks.push_back(Ask { ring, ..Ask::new("giulia wants to chat. Accept?".into(), answer) });
        let (bell, title) = app.ringing(t0);
        assert!(bell);
        let title = title.unwrap();
        assert!(title.contains("giulia") && title.ends_with("is calling"), "{title}");
        assert!(!title.chars().any(char::is_control), "{title:?}");
        // Nothing more until the second stroke, and the title stays.
        assert_eq!(app.ringing(t0 + Duration::from_millis(100)), (false, None));
        assert_eq!(app.ringing(t0 + RING_GAP), (true, None));
        assert_eq!(app.ringing(t0 + RING_GAP), (false, None));

        // Answered: the title goes back, once.
        app.on_key(key(KeyCode::Char('n')));
        assert!(app.asks.is_empty());
        assert_eq!(app.ringing(t0 + RING_EVERY * 2), (false, Some("antwire".into())));
        assert_eq!(app.ringing(t0 + RING_EVERY * 3), (false, None));

        // A call left waiting longer than a caller waits falls silent.
        let (answer, _decided) = mpsc::channel();
        let ring = Some(Ringing::new("sakura", t0));
        app.asks.push_back(Ask { ring, ..Ask::new("sakura wants to chat. Accept?".into(), answer) });
        let late = t0 + pheromone::RING_TIMEOUT;
        assert_eq!(app.ringing(late), (false, None));
        assert_eq!(app.asks.len(), 1);
    }

    /// A visitor pages the sysop from the room. The sysop invites it, the
    /// invitation travels in the room session and the visitor's call is let
    /// in without a second question. A call nobody invited is still asked.
    #[test]
    fn a_page_lets_the_sysop_start_a_chat() {
        use pheromone::Mode;
        use pheromone::testing::{node, node_flags};
        let dir = std::env::temp_dir().join(format!("antwire-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = crate::bbs::tests::TestRoom(dir.clone());
        std::fs::write(
            dir.join("main.rhai"),
            r#"fn main() { print(`paged:${page("help me please")}|`); loop { key(); } }"#,
        )
        .unwrap();
        let (host, host_sessions) = node_flags("sysop", Mode::Direct, None, crate::proto::FLAG_BBS);
        let (guest, _g) = node("visitor", Mode::Direct, Some(host.port()));
        let (stranger, _s) = node("stranger", Mode::Direct, Some(host.port()));
        guest.tick();
        stranger.tick();

        let room = Room::open(&dir).unwrap();
        room.set_sysop("sysop");
        crate::proto::set_chats(&host, true);
        let (ui_tx, ui_rx) = mpsc::channel();
        take_sessions(&host, host_sessions, Some(room), &Arc::default(), &ui_tx);
        let mut app = App::new(Arc::clone(&host), ui_tx, std::env::temp_dir());

        // The visitor enters the room. Its reader answers Ping and reports
        // what the room shows and the invitation.
        let c = crate::proto::open(&guest, "sysop", Kind::Bbs, |_| false).unwrap();
        let Session { tx, mut rx, .. } = c;
        let (seen_tx, seen) = mpsc::channel();
        let pong = tx.clone();
        std::thread::spawn(move || {
            while let Ok(m) = rx.recv() {
                let _ = match m {
                    Msg::BbsOut(b) => seen_tx.send(String::from_utf8_lossy(&b).into_owned()),
                    Msg::BbsChat => seen_tx.send("[invited]".into()),
                    Msg::Ping => pong.send(&Msg::Pong).map_err(|_| mpsc::SendError(String::new())),
                    _ => Ok(()),
                };
            }
        });
        let mut shown = String::new();
        let mut until = |want: &str| {
            let start = Instant::now();
            while !shown.contains(want) {
                assert!(start.elapsed() < Duration::from_secs(10), "visitor never saw {want}: {shown:?}");
                if let Ok(t) = seen.recv_timeout(Duration::from_millis(50)) {
                    shown.push_str(&t);
                }
            }
        };

        // The page reaches the sysop at the keyboard.
        until("paged:true|");
        pump(&mut app, &ui_rx, "no page asked about", |a| asking(a, "\"help me please\""));
        assert!(asking(&app, "visitor@") && asking(&app, "(IT)"));
        // The sysop answers y: the visitor is invited in its room session.
        app.on_key(key(KeyCode::Char('y')));
        pump(&mut app, &ui_rx, "the invitation was not recorded", |a| !a.invited.is_empty());
        until("[invited]");

        // The visitor calls back and is let in at once. Calling waits for
        // the answer, so it runs beside the interface.
        let g = Arc::clone(&guest);
        let calling = std::thread::spawn(move || crate::proto::open(&g, "sysop", Kind::Chat, |_| false));
        pump(&mut app, &ui_rx, "no chat tab for the visitor", |a| {
            a.tabs.iter().any(|t| named(&t.peer, "visitor") && matches!(t.body, Body::Chat { .. }))
        });
        let mut call = calling.join().unwrap().unwrap();
        assert!(!asking(&app, "wants to chat"));
        assert_eq!(call.rx.recv().unwrap(), Msg::ChatAccept);
        let idx = app.tabs.iter().position(|t| named(&t.peer, "visitor") && t.accepted).unwrap();
        app.chat_line(idx, "hello, tell me".into());
        assert_eq!(call.rx.recv().unwrap(), Msg::Chat("hello, tell me".into()));

        // The invitation is used up: nobody else gets in without a question.
        let s = Arc::clone(&stranger);
        let _other = std::thread::spawn(move || crate::proto::open(&s, "sysop", Kind::Chat, |_| false));
        pump(&mut app, &ui_rx, "the stranger was not asked about", |a| {
            asking(a, "stranger@") && asking(a, "(IT)")
        });
        assert_eq!(app.tabs.iter().filter(|t| matches!(t.body, Body::Chat { .. })).count(), 1);
    }

    /// Both sides of an open chat ping each other, so a quiet chat stays
    /// open far longer than SESSION_TIMEOUT. A peer that stops answering is
    /// gone after it, with a reason the person understands.
    #[test]
    fn quiet_chats_stay_open_and_silent_peers_are_noticed() {
        use pheromone::Mode;
        use pheromone::testing::node;
        let (host, host_sessions) = node("keeper", Mode::Direct, None);
        let (guest, guest_sessions) = node("caller", Mode::Direct, Some(host.port()));
        let (mute, _m) = node("mute", Mode::Direct, Some(host.port()));
        guest.tick();
        mute.tick();
        crate::proto::set_chats(&host, true);
        let (ui_tx, ui_rx) = mpsc::channel();
        take_sessions(&host, host_sessions, None, &Arc::default(), &ui_tx);
        let mut app = App::new(Arc::clone(&host), ui_tx, std::env::temp_dir());
        let (g_tx, g_rx) = mpsc::channel();
        take_sessions(&guest, guest_sessions, None, &Arc::default(), &g_tx);
        let mut g_app = App::new(Arc::clone(&guest), g_tx, std::env::temp_dir());

        g_app.open("keeper".into(), Kind::Chat);
        pump(&mut app, &ui_rx, "the call did not ring", |a| asking(a, "caller@") && asking(a, "(IT)"));
        app.on_key(key(KeyCode::Char('y')));
        pump(&mut app, &ui_rx, "no chat tab on the host", |a| a.tabs.len() == 1);
        pump(&mut g_app, &g_rx, "the caller never saw the accept", |a| {
            a.tabs.first().is_some_and(|t| t.accepted)
        });
        // Three times the silence that ends a session, without a word.
        let end = Instant::now() + SESSION_TIMEOUT * 3;
        while Instant::now() < end {
            for (a, rx) in [(&mut app, &ui_rx), (&mut g_app, &g_rx)] {
                while let Ok(ev) = rx.try_recv() {
                    a.on_ui(ev);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(app.tabs[0].alive && g_app.tabs[0].alive, "{:?}", app.tabs[0].note);

        // A peer that never answers a Ping: the host notices.
        let m = Arc::clone(&mute);
        let calling = std::thread::spawn(move || crate::proto::open(&m, "keeper", Kind::Chat, |_| false));
        pump(&mut app, &ui_rx, "the mute call did not ring", |a| asking(a, "mute@") && asking(a, "(IT)"));
        app.on_key(key(KeyCode::Char('y')));
        let _call = calling.join().unwrap().unwrap();
        pump(&mut app, &ui_rx, "the silent peer was never noticed", |a| {
            a.tabs.iter().any(|t| named(&t.peer, "mute") && !t.alive)
        });
        let t = app.tabs.iter().find(|t| named(&t.peer, "mute")).unwrap();
        assert!(t.note.as_deref().is_some_and(|n| n.contains("nothing heard")), "{:?}", t.note);
        assert!(app.tabs[0].alive);
    }

    fn ant(handle: &str) -> Ant {
        Ant {
            name: handle.split('@').next().unwrap().into(),
            handle: handle.into(),
            fingerprint: String::new(),
            country: "IT".into(),
            flags: 0,
            online: true,
        }
    }

    fn typed(i: &Input) -> String {
        i.text.iter().collect()
    }

    #[test]
    fn at_adds_the_digits_of_the_only_node_of_a_name() {
        let colony = [ant("ada@3f9a1"), ant("blaze@07c2e"), ant("blaze@9a1e0")];
        let mut i = Input::default();
        i.insert("/chat Ada");
        assert_eq!(i.at(&colony), None);
        assert_eq!(typed(&i), "/chat Ada@3f9a1");
        let mut i = Input::default();
        i.insert("/chat blaze");
        assert_eq!(i.at(&colony).as_deref(), Some("blaze@07c2e  blaze@9a1e0"));
        assert_eq!(typed(&i), "/chat blaze@");
        let mut i = Input::default();
        i.insert("nobody");
        assert_eq!(i.at(&colony), None);
        assert_eq!(typed(&i), "nobody@");
    }

    #[test]
    fn a_name_picks_a_node_only_when_it_is_the_only_one() {
        use pheromone::Mode;
        use pheromone::testing::node;
        let (me, _m) = node("picker", Mode::Direct, None);
        let (ui_tx, _ui_rx) = mpsc::channel();
        let mut app = App::new(me, ui_tx, std::env::temp_dir());
        app.colony = vec![ant("ada@3f9a1"), ant("blaze@07c2e"), ant("blaze@9a1e0")];
        assert_eq!(app.ant("ada").map(|a| a.handle.as_str()), Some("ada@3f9a1"));
        assert_eq!(app.ant("blaze@9a1e0").map(|a| a.handle.as_str()), Some("blaze@9a1e0"));
        assert!(app.ant("blaze").is_none());
    }

    /// Space puts the star and moves the node to the top, with the
    /// selection on it. A second one takes it back.
    #[test]
    fn space_marks_a_favorite_and_moves_it_up() {
        use pheromone::Mode;
        use pheromone::testing::{node, wait_for};
        let (me, _m) = node("stars", Mode::Direct, None);
        let (a, _a) = node("aaa", Mode::Direct, Some(me.port()));
        let (z, _z) = node("zzz", Mode::Direct, Some(me.port()));
        a.tick();
        z.tick();
        wait_for("both nodes", Duration::from_secs(10), || me.colony().len() == 2);
        let (ui_tx, _ui_rx) = mpsc::channel();
        let mut app = App::new(me, ui_tx, std::env::temp_dir());
        let names = |app: &App| app.colony.iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&app), ["aaa", "zzz"]);
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Char(' ')));
        assert_eq!((names(&app), app.home_sel), (vec!["zzz".into(), "aaa".into()], 0));
        let line = |app: &App, i: usize| ant_line(&app.colony[i], &app.gate);
        assert!(line(&app, 0).contains("* zzz@") && !line(&app, 1).contains(STAR));
        // What is drawn again in color stands exactly on the line.
        for i in 0..2 {
            for (x, part, _) in ant_accents(&app.colony[i], &app.gate) {
                assert_eq!(line(&app, i)[x..x + part.len()], part);
            }
        }
        assert_eq!(ant_accents(&app.colony[0], &app.gate).len(), 2);
        // The columns do not move.
        assert_eq!(line(&app, 0).width(), line(&app, 1).width());
        app.on_key(key(KeyCode::Char(' ')));
        assert_eq!((names(&app), app.home_sel), (vec!["aaa".into(), "zzz".into()], 1));
        // In a command a space is a space.
        app.home_input.insert("/chat");
        app.on_key(key(KeyCode::Char(' ')));
        assert!(!app.gate.favorites.has(&app.colony[1].fingerprint));
        // A blocked node goes last and loses the star.
        app.home_input.clear();
        app.home_sel = 0;
        app.on_key(key(KeyCode::Char(' ')));
        app.home_command("/block aaa");
        assert_eq!(names(&app), ["zzz", "aaa"]);
        assert!(line(&app, 1).contains("blocked") && !line(&app, 1).contains(STAR));
        app.chat("aaa".into());
        assert!(app.connecting.is_empty(), "a blocked node is not called");
    }

    /// /block closes the chat, sends the visitor out of the room and
    /// refuses the next calls and visits, all without a word to the person.
    /// /unblock lets the node back.
    #[test]
    fn a_blocked_node_is_refused() {
        use pheromone::Mode;
        use pheromone::testing::{node, node_flags, wait_for};
        let dir = std::env::temp_dir().join(format!("antwire-block-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = crate::bbs::tests::TestRoom(dir.clone());
        std::fs::write(dir.join("main.rhai"), r#"fn main() { print("welcome"); loop { key(); } }"#).unwrap();
        let (host, calls) = node_flags("bouncer", Mode::Direct, None, crate::proto::FLAG_BBS);
        let (pest, _p) = node("pest", Mode::Direct, Some(host.port()));
        pest.tick();
        crate::proto::set_chats(&host, true);
        let room = Room::open(&dir).unwrap();
        let (ui_tx, ui_rx) = mpsc::channel();
        let mut app = App::new(Arc::clone(&host), ui_tx.clone(), std::env::temp_dir());
        app.room = Some(Arc::clone(&room));
        take_sessions(&host, calls, Some(Arc::clone(&room)), &app.gate, &ui_tx);

        let visit = crate::proto::open(&pest, "bouncer", Kind::Bbs, |_| false).unwrap();
        wait_for("the visitor", Duration::from_secs(10), || room.visitors() == 1);
        let p = Arc::clone(&pest);
        let calling = std::thread::spawn(move || crate::proto::open(&p, "bouncer", Kind::Chat, |_| false));
        pump(&mut app, &ui_rx, "nobody rang", |a| asking(a, "pest@"));
        app.on_key(key(KeyCode::Char('y')));
        pump(&mut app, &ui_rx, "no chat", |a| a.tabs.len() == 1);
        let _chat = calling.join().unwrap().unwrap();

        // Alone in the chat tab it means that node.
        app.chat_line(0, "/block".into());
        assert!(app.tabs.is_empty());
        wait_for("the visitor to go", Duration::from_secs(10), || room.visitors() == 0);
        drop(visit);

        for kind in [Kind::Bbs, Kind::Chat] {
            assert!(crate::proto::open(&pest, "bouncer", kind, |_| false).is_err(), "{kind:?} by name");
        }
        // By address the connection opens and closes at once.
        let at = format!("127.0.0.1:{}", host.port());
        for kind in [Kind::Bbs, Kind::Chat] {
            if let Ok(mut s) = crate::proto::open(&pest, &at, kind, |_| true) {
                assert_eq!(s.rx.recv().unwrap(), Msg::Close(NOT_AVAILABLE.into()), "{kind:?} by address");
            }
        }
        while let Ok(ev) = ui_rx.try_recv() {
            app.on_ui(ev);
        }
        assert!(app.asks.is_empty() && app.tabs.is_empty());
        assert_eq!(room.visitors(), 0);

        app.home_command("/unblock pest");
        assert!(app.gate.blocked.all().is_empty());
        let _back = crate::proto::open(&pest, "bouncer", Kind::Bbs, |_| false).unwrap();
        wait_for("the visitor back", Duration::from_secs(10), || room.visitors() == 1);
    }

    /// After a block a key never seen before is refused, while the nodes
    /// already around and the favorites get in.
    #[test]
    fn a_new_key_waits_after_a_block() {
        use pheromone::Mode;
        use pheromone::testing::{node, node_flags, wait_for};
        let dir = std::env::temp_dir().join(format!("antwire-newkey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = crate::bbs::tests::TestRoom(dir.clone());
        std::fs::write(dir.join("main.rhai"), r#"fn main() { print("welcome"); loop { key(); } }"#).unwrap();
        let (host, calls) = node_flags("doorman", Mode::Direct, None, crate::proto::FLAG_BBS);
        let (pest, _p) = node("nuisance", Mode::Direct, Some(host.port()));
        let (regular, _r) = node("regular", Mode::Direct, Some(host.port()));
        crate::proto::set_chats(&host, true);
        pest.tick();
        regular.tick();
        wait_for("the colony", Duration::from_secs(10), || host.colony().len() == 2);
        let room = Room::open(&dir).unwrap();
        let (ui_tx, ui_rx) = mpsc::channel();
        let mut app = App::new(Arc::clone(&host), ui_tx.clone(), std::env::temp_dir());
        app.room = Some(Arc::clone(&room));
        take_sessions(&host, calls, Some(Arc::clone(&room)), &app.gate, &ui_tx);
        app.home_command("/block nuisance");
        assert!(app.flash.as_ref().is_some_and(|(t, _)| t.contains("wait 30 minutes")), "{:?}", app.flash);

        let (again, _a) = node("newkey", Mode::Direct, Some(host.port()));
        again.tick();
        wait_for("the new key", Duration::from_secs(10), || host.colony().len() == 3);
        for kind in [Kind::Bbs, Kind::Chat] {
            assert!(crate::proto::open(&again, "doorman", kind, |_| false).is_err(), "{kind:?}");
        }
        while let Ok(ev) = ui_rx.try_recv() {
            app.on_ui(ev);
        }
        assert!(app.asks.is_empty(), "nobody rang");
        let _old = crate::proto::open(&regular, "doorman", Kind::Bbs, |_| false).unwrap();
        wait_for("the regular", Duration::from_secs(10), || room.visitors() == 1);

        app.refresh();
        app.home_sel = app.colony.iter().position(|a| a.name == "newkey").unwrap();
        app.on_key(key(KeyCode::Char(' ')));
        let _friend = crate::proto::open(&again, "doorman", Kind::Bbs, |_| false).unwrap();
        wait_for("the favorite", Duration::from_secs(10), || room.visitors() == 2);
    }

    #[test]
    fn nick_renames_now_and_in_the_ini_once_a_minute() {
        use pheromone::Mode;
        use pheromone::testing::node;
        let dir = std::env::temp_dir().join(format!("antwire-nick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("antwire.ini");
        std::fs::write(&ini, "[node]\nname = before\nport = 1\n").unwrap();
        let (me, _m) = node("before", Mode::Direct, None);
        let (ui_tx, _ui_rx) = mpsc::channel();
        let mut app = App::new(Arc::clone(&me), ui_tx, std::env::temp_dir());
        app.config = Some(ini.clone());
        app.home_command("/nick Fl@re");
        assert_eq!(me.name(), "before", "an invalid name changes nothing");
        app.home_command("/nick After");
        assert_eq!(me.name(), "after");
        assert!(me.handle().starts_with("after@"));
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), "[node]\nname = after\nport = 1\n");
        app.home_command("/nick again");
        assert_eq!(me.name(), "after");
        assert!(app.flash.as_ref().is_some_and(|(t, _)| t.contains("one name change a minute")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn input_edits_like_a_shell_line() {
        let mut i = Input::default();
        for c in "hello world".chars() {
            i.key(&key(KeyCode::Char(c)));
        }
        i.key(&key(KeyCode::Home));
        i.key(&key(KeyCode::Delete));
        i.key(&key(KeyCode::Char('H')));
        i.key(&key(KeyCode::End));
        i.key(&key(KeyCode::Backspace));
        i.insert("d!\n");
        assert_eq!(i.key(&key(KeyCode::Enter)).as_deref(), Some("Hello world! "));
        assert!(i.is_empty());
        i.insert("abc");
        i.key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert!(i.is_empty());
    }

    #[test]
    fn input_scrolls_to_keep_the_cursor_visible() {
        let mut i = Input::default();
        i.insert("0123456789");
        let (text, col) = i.view(5);
        assert_eq!((text.as_str(), col), ("6789", 4));
        i.key(&key(KeyCode::Home));
        let (text, col) = i.view(5);
        assert_eq!((text.as_str(), col), ("01234", 0));
    }

    #[test]
    fn wrapping_and_fitting_count_columns() {
        assert_eq!(wrap("abcdef", 4), vec!["abcd", "ef"]);
        assert_eq!(wrap("🐜🐜🐜", 4), vec!["🐜🐜", "🐜"]);
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("🐜🐜🐜", 5), "🐜🐜 ");
        assert_eq!(wrap("", 4), vec![""]);
    }
}

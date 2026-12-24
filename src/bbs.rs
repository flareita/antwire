//! BBS rooms: Rhai scripts with a small API and hard limits (SPEC.md 7).
//!
//! A visit is a script run in its own thread. It talks to the visitor
//! through two channels: output bytes (ANSI, UTF-8) and key names.

use crate::cp437;
use crate::edit::{Editor, Mirror};
use anyhow::{Context, Result, bail};
use rhai::{Array, Dynamic, Engine, EvalAltResult, Map, Scope};
use std::cell::Cell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Fallible<T> = Result<T, Box<EvalAltResult>>;
type Emit = Rc<dyn Fn(&str) -> Fallible<()>>;

pub const MAX_OPS: u64 = 1_000_000;
const MAX_STRING: usize = 64 * 1024;
const MAX_ITEMS: usize = 10_000;
/// Text `lines` and `since` give at once. Rhai counts the strings of a list
/// together and stops the script past `MAX_STRING`.
const MAX_LIST: usize = 60 * 1024;
const MAX_CALLS: usize = 32;
/// Output allowed between two waits for input.
const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_SHOW: u64 = 256 * 1024;
const MAX_LINE: usize = 1024;
const MAX_DATA_FILE: u64 = 1024 * 1024;
/// Files in the data folder of a room.
const MAX_DATA_FILES: usize = 1000;
/// Bytes `append` may bring the data folder of a room to, whatever the
/// visitors do. A host is often a small computer.
const MAX_DATA_BYTES: u64 = 32 * 1024 * 1024;
/// Enough for an evening of chat, not enough to fill a disk.
const MAX_WRITES: u32 = 1000;
/// Places like a chat line hold at most this many visitors.
const MAX_SEATS: i64 = 64;
const MAX_KEYS: usize = 1000;
const MAX_KEY: usize = 64;
const MAX_VALUE: usize = 1024;
const IDLE: Duration = Duration::from_secs(15 * 60);
/// What `wait(ms)` gives back per millisecond waited, so animations run
/// but cannot flood the visitor or burn the host's CPU.
const OPS_PER_MS: u64 = 250;
const BYTES_PER_MS: usize = 64;
pub const MAX_VISITORS: usize = 16;
/// The host pings a remote visitor this often. A visitor silent for
/// `SESSION_TIMEOUT` is gone, even if its connection was never closed.
pub const SESSION_PING: Duration =
    if cfg!(test) { Duration::from_millis(500) } else { Duration::from_secs(30) };
pub const SESSION_TIMEOUT: Duration =
    if cfg!(test) { Duration::from_secs(2) } else { Duration::from_secs(90) };
/// Keys waiting for the script. A visitor typing faster than the script
/// reads loses keys instead of filling the host's memory.
pub const KEY_QUEUE: usize = 256;
/// Keys a remote visitor may send per second, with bursts up to
/// `KEY_BURST` for pasted text. Each key gives the script its full work
/// budget back, so without a rate a flood of keys would burn the CPU.
const KEY_RATE: f64 = 50.0;
const KEY_BURST: f64 = 256.0;
/// Keys dropped before the visitor is sent away for flooding.
const FLOOD_DROPS: u32 = 1000;
/// `page(text)`: one line for the sysop, nothing more.
const PAGE_LEN: usize = 200;
/// The same visitor pages at most once in this time.
const PAGE_HOLD: Duration = Duration::from_secs(10 * 60);
/// All visitors together, against someone who changes identity.
const PAGES_PER_HOUR: usize = 20;

/// A room folder shared by all its visitors.
pub struct Room {
    dir: PathBuf,
    /// Where `append` and `set` write, `data/` inside the room.
    data: PathBuf,
    /// Serialises writes to `data/` and keeps how full it is, read from
    /// the disk at the first `append` only.
    data_lock: Mutex<Option<Usage>>,
    visitors: AtomicUsize,
    /// The host's name, for `sysop()`.
    sysop: Mutex<String>,
    /// Sent to every visitor, who remembers it for its lists.
    title: Mutex<String>,
    /// Whether the host is at the interface and can take a chat.
    sysop_here: AtomicBool,
    /// Numbered seats taken with `join(place, max)`.
    seats: Mutex<Vec<Seat>>,
    /// The connections of the remote visitors, to send one away.
    guests: Mutex<Vec<([u8; 32], crate::proto::Tx)>>,
    next_visit: AtomicU64,
    pager: Mutex<Pager>,
    /// Where pages go while the host runs the interface.
    pages: Mutex<Option<Sender<Page>>>,
    /// The most work done between two calls of `wait`, for the tests.
    #[cfg(test)]
    step_ops: AtomicU64,
}

/// Limits for `page`: per visitor and for the whole room.
#[derive(Default)]
struct Pager {
    last: std::collections::HashMap<String, Instant>,
    recent: std::collections::VecDeque<Instant>,
}

impl Pager {
    fn allow(&mut self, fingerprint: &str, now: Instant) -> bool {
        let hour = Duration::from_secs(3600);
        self.recent.retain(|t| now.saturating_duration_since(*t) < hour);
        self.last.retain(|_, t| now.saturating_duration_since(*t) < PAGE_HOLD);
        if self.last.contains_key(fingerprint) || self.recent.len() >= PAGES_PER_HOUR {
            return false;
        }
        self.last.insert(fingerprint.to_string(), now);
        self.recent.push_back(now);
        true
    }
}

/// A page for the sysop at the interface. `invite` asks the visitor, over
/// its room session, to open a chat with the host.
pub struct Page {
    /// Who pages, as `Node::caller` describes it.
    pub from: String,
    pub key: [u8; 32],
    pub text: String,
    pub invite: crate::proto::Tx,
}

/// A visitor sitting in a place of the room, such as a chat line.
struct Seat {
    place: String,
    number: i64,
    visit: u64,
    who: Visitor,
}

/// Who is visiting, as the script sees it.
#[derive(Clone)]
pub struct Visitor {
    pub name: String,
    pub fingerprint: String,
    pub country: String,
}

/// What a room sends to its visitor.
pub enum Out {
    Bytes(Vec<u8>),
    /// `offer(file)`: the visitor may download it. `reply` learns whether
    /// the file arrived.
    Offer {
        path: PathBuf,
        reply: Sender<bool>,
    },
    /// `page(text)`: a line for the sysop, already cleaned and allowed.
    Page(String),
    /// `debug(x)`: a note for whoever writes the room, never for visitors.
    Debug(String),
}

/// Ends a visit. Dropping it closes the output channel.
pub struct Visit {
    pub keys: SyncSender<String>,
    pub output: Receiver<Out>,
}

impl Room {
    pub fn open(dir: &Path) -> Result<Arc<Room>> {
        let dir = dir.canonicalize().with_context(|| format!("room folder {}", dir.display()))?;
        if !dir.join("main.rhai").is_file() {
            bail!("{} has no main.rhai", dir.display());
        }
        Ok(Arc::new(Room {
            data: dir.join("data"),
            dir,
            data_lock: Mutex::new(None),
            visitors: AtomicUsize::new(0),
            sysop: Mutex::new(String::new()),
            title: Mutex::new(String::new()),
            sysop_here: AtomicBool::new(false),
            seats: Mutex::new(Vec::new()),
            guests: Mutex::new(Vec::new()),
            next_visit: AtomicU64::new(1),
            pager: Mutex::new(Pager::default()),
            pages: Mutex::new(None),
            #[cfg(test)]
            step_ops: AtomicU64::new(0),
        }))
    }

    pub fn set_sysop(&self, name: &str) {
        *self.sysop.lock().unwrap() = name.to_string();
    }

    pub fn set_title(&self, title: &str) {
        *self.title.lock().unwrap() = crate::titles::tidy(title);
    }

    /// Set while the host runs the interface, where chats open as tabs.
    pub fn set_sysop_here(&self, here: bool) {
        self.sysop_here.store(here, Ordering::Relaxed);
    }

    /// Pages from visitors go to `to` from now on.
    pub fn on_page(&self, to: Sender<Page>) {
        *self.pages.lock().unwrap() = Some(to);
    }

    /// Ends the visits of the node with this fingerprint.
    pub fn send_away(&self, id: &[u8; 16]) {
        for (_, tx) in self.guests.lock().unwrap().iter().filter(|(k, _)| k[..16] == id[..]) {
            let _ = tx.send(&Msg::Close("bye".into()));
            tx.shutdown();
        }
    }

    /// Visits running now.
    pub fn visitors(&self) -> usize {
        self.visitors.load(Ordering::SeqCst)
    }

    /// Starts a visit in its own thread.
    pub fn visit(self: &Arc<Self>, who: Visitor) -> Result<Visit> {
        if self.visitors.fetch_add(1, Ordering::SeqCst) >= MAX_VISITORS {
            self.visitors.fetch_sub(1, Ordering::SeqCst);
            bail!("the room is full, try again later");
        }
        let (key_tx, key_rx) = std::sync::mpsc::sync_channel(KEY_QUEUE);
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let room = Arc::clone(self);
        let visit = self.next_visit.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let err = run(&room, who, visit, key_rx, out_tx.clone()).err();
            if let Some(e) = err {
                let msg = format!("\r\n\x1b[0;31m[room stopped: {}]\x1b[0m\r\n", one_line(&e));
                let _ = out_tx.send(Out::Bytes(msg.into_bytes()));
            }
            // Whoever leaves gives back their seats.
            room.seats.lock().unwrap().retain(|s| s.visit != visit);
            room.visitors.fetch_sub(1, Ordering::SeqCst);
            // Only now: the host learns the visit ended and logs the count.
            drop(out_tx);
        });
        Ok(Visit { keys: key_tx, output: out_rx })
    }

    /// A path inside the room. Anything that could leave it is refused.
    fn inside(&self, rel: &str) -> Result<PathBuf, Box<EvalAltResult>> {
        let p = Path::new(rel);
        if rel.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(format!("path not allowed: {rel}").into());
        }
        let full = self.dir.join(p);
        // Follow links and check again, so a symlink cannot point outside.
        if let Ok(real) = full.canonicalize()
            && !real.starts_with(&self.dir)
        {
            return Err(format!("path not allowed: {rel}").into());
        }
        Ok(full)
    }

    fn data(&self, name: &str) -> Result<PathBuf, Box<EvalAltResult>> {
        let ok = !name.is_empty()
            && name.len() <= 64
            && !name.starts_with('.')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        if !ok {
            return Err(format!("bad data file name: {name}").into());
        }
        std::fs::create_dir_all(&self.data).map_err(|e| e.to_string())?;
        let full = self.data.join(name);
        // Follow links, so a symlink cannot point outside.
        if let (Ok(real), Ok(base)) = (full.canonicalize(), self.data.canonicalize())
            && !real.starts_with(base)
        {
            return Err(format!("path not allowed: {name}").into());
        }
        Ok(full)
    }
}

/// How full the data folder of a room is.
struct Usage {
    files: usize,
    bytes: u64,
}

impl Usage {
    fn of(dir: &Path) -> Usage {
        let mut u = Usage { files: 0, bytes: 0 };
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            u.files += 1;
            u.bytes += e.metadata().map_or(0, |m| m.len());
        }
        u
    }
}

/// The last `n` lines of a file, read backwards from its end in blocks
/// like tail does: a long file costs only what is shown. A missing file
/// has none.
fn tail(path: &Path, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    const BLOCK: u64 = 8 * 1024;
    let Ok(mut f) = std::fs::File::open(path) else { return Vec::new() };
    let Ok(len) = f.seek(SeekFrom::End(0)) else { return Vec::new() };
    if n == 0 || len == 0 {
        return Vec::new();
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut at = len;
    // The file's last line end ends a line, it does not start one.
    let breaks = |buf: &[u8]| buf.iter().filter(|&&b| b == b'\n').count();
    while at > 0 && breaks(&buf[..buf.len().saturating_sub(1)]) < n {
        let start = at.saturating_sub(BLOCK);
        let mut block = vec![0; (at - start) as usize];
        if f.seek(SeekFrom::Start(start)).is_err() || f.read_exact(&mut block).is_err() {
            return Vec::new();
        }
        block.extend_from_slice(&buf);
        buf = block;
        at = start;
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

fn one_line(e: &anyhow::Error) -> String {
    format!("{e:#}").replace(['\r', '\n'], " ")
}

/// Text from scripts and data files, with line ends the terminal understands.
fn crlf(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let mut prev = '\0';
    for c in s.chars() {
        if c == '\n' && prev != '\r' {
            out.push('\r');
        }
        out.push(c);
        prev = c;
    }
    out
}

fn sgr(name: &str, background: bool) -> Option<u8> {
    let base = match name.strip_prefix("bright_").unwrap_or(name) {
        "black" => 0,
        "red" => 1,
        "green" => 2,
        "yellow" => 3,
        "blue" => 4,
        "magenta" => 5,
        "cyan" => 6,
        "white" => 7,
        "default" => return Some(if background { 49 } else { 39 }),
        _ => return None,
    };
    let bright = name.starts_with("bright_");
    Some(match (background, bright) {
        (false, false) => 30 + base,
        (false, true) => 90 + base,
        (true, false) => 40 + base,
        (true, true) => 100 + base,
    })
}

/// A room may split its script over this many `.rhai` files.
const MAX_SCRIPTS: usize = 64;
/// All the scripts of a room together.
const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;

/// The scripts of a room: `main.rhai` first, then every other `.rhai` file
/// of its folder by name. Links are left out, as are subfolders.
fn scripts(dir: &Path) -> Result<Vec<(String, String)>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".rhai") && n != "main.rhai")
        .collect();
    names.sort();
    names.insert(0, "main.rhai".into());
    if names.len() > MAX_SCRIPTS {
        bail!("the room has {} .rhai files, at most {MAX_SCRIPTS} are allowed", names.len());
    }
    let mut total = 0;
    let mut out = Vec::new();
    for name in names {
        let path = dir.join(&name);
        total += std::fs::metadata(&path).map_or(0, |m| m.len());
        if total > MAX_SCRIPT_BYTES {
            bail!("the .rhai files of the room take more than 1 MiB");
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {name}"))?;
        out.push((name, text));
    }
    Ok(out)
}

/// Why the scripts of a room do not make one program.
enum Broken {
    Parse { file: String, err: rhai::ParseError },
    Twice { name: String, first: String, second: String },
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Broken::Parse { file, err } => write!(f, "{file}: {err}"),
            Broken::Twice { name, first, second } => {
                write!(f, "fn {name} is written twice, in {first} and in {second}")
            }
        }
    }
}

/// The program of a room and the file of each function, by name and
/// number of parameters.
struct Program {
    ast: rhai::AST,
    homes: std::collections::HashMap<(String, usize), String>,
}

impl Program {
    /// The file of the first function named in an error, or main.rhai.
    fn file_of_error(&self, error: &str) -> &str {
        let name = error.split("in call to function '").nth(1).and_then(|r| r.split('\'').next());
        name.and_then(|n| self.homes.iter().find(|((f, _), _)| f == n).map(|(_, file)| file.as_str()))
            .unwrap_or("main.rhai")
    }
}

/// Compiles every file on its own, so errors keep their own lines, then
/// joins them: a function of one file can be called from all the others.
fn compile(engine: &Engine, scripts: &[(String, String)]) -> Result<Program, Broken> {
    let mut ast = rhai::AST::empty();
    let mut homes: std::collections::HashMap<(String, usize), String> = std::collections::HashMap::new();
    for (file, text) in scripts {
        let part = engine.compile(text).map_err(|err| Broken::Parse { file: file.clone(), err })?;
        for f in part.iter_functions() {
            let key = (f.name.to_string(), f.params.len());
            if let Some(first) = homes.get(&key)
                && first != file
            {
                return Err(Broken::Twice { name: key.0, first: first.clone(), second: file.clone() });
            }
            homes.insert(key, file.clone());
        }
        ast.combine(part);
    }
    Ok(Program { ast, homes })
}

/// The engine with the room limits, shared by visits and `antwire check`.
/// Built without modules, closures or the optimizer: `import`
/// does not even parse and the engine stays small.
fn new_engine() -> Engine {
    use rhai::packages::{
        BasicArrayPackage, BasicMapPackage, BasicMathPackage, CorePackage, LogicPackage, MoreStringPackage,
        Package,
    };
    // The standard library without blobs and bit fields, which rooms do
    // not need. Adding a package later breaks no room, removing one would.
    let mut engine = Engine::new_raw();
    for package in [
        CorePackage::new().as_shared_module(),
        LogicPackage::new().as_shared_module(),
        BasicMathPackage::new().as_shared_module(),
        BasicArrayPackage::new().as_shared_module(),
        BasicMapPackage::new().as_shared_module(),
        MoreStringPackage::new().as_shared_module(),
    ] {
        engine.register_global_module(package);
    }
    engine.set_max_strings_interned(1024);
    engine
        .set_max_string_size(MAX_STRING)
        .set_max_array_size(MAX_ITEMS)
        .set_max_map_size(MAX_ITEMS)
        .set_max_call_levels(MAX_CALLS)
        .set_max_expr_depths(64, 32);
    engine.disable_symbol("eval");
    engine.disable_symbol("import");
    engine
}

/// `antwire check`: compiles the room, shows errors with their line and
/// runs it for a moment without a visitor to catch early mistakes.
pub fn check(dir: &Path) -> Result<()> {
    let mut room = Room::open(dir)?;
    // The test visit writes in a scratch folder, never in the room's data.
    let scratch = std::env::temp_dir().join(format!("antwire-check-{}", std::process::id()));
    Arc::get_mut(&mut room).expect("not shared yet").data = scratch.clone();
    let result = check_room(&room, dir);
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

fn check_room(room: &Arc<Room>, dir: &Path) -> Result<()> {
    let scripts = scripts(&room.dir)?;
    let text_of = |file: &str| scripts.iter().find(|(f, _)| f == file).map_or("", |(_, t)| t.as_str());
    let program = match compile(&new_engine(), &scripts) {
        Ok(p) => p,
        Err(Broken::Parse { file, err: e }) => {
            let line = e.position().line().unwrap_or(0);
            let col = e.position().position().unwrap_or(1);
            eprintln!("{file}:{line}:{col}: {}", e.err_type());
            show_line(text_of(&file), line, col);
            let what = e.err_type().to_string();
            if what.contains("';'") {
                eprintln!("hint  a ; is probably missing at the end of the line before");
            } else if what.contains("reserved keyword") {
                eprintln!("hint  Rhai keeps that word for itself, pick another name");
            }
            bail!("the room does not compile");
        }
        Err(twice) => {
            eprintln!("error {twice}");
            eprintln!("hint  every function of the room needs its own name, whatever file it is in");
            bail!("the room does not compile");
        }
    };
    if program.homes.get(&("main".to_string(), 0)).map(String::as_str) != Some("main.rhai") {
        bail!("main.rhai has no fn main(), where every visit starts");
    }
    let files: Vec<&str> = scripts.iter().map(|(f, _)| f.as_str()).collect();
    let verb = if files.len() == 1 { "compiles" } else { "compile" };
    println!("ok    {} {verb}, {} functions", files.join(", "), program.homes.len());
    for (file, script) in &scripts {
        warn_escapes(file, script);
    }

    // Files that show() and read() could not use.
    let mut big = Vec::new();
    let mut stack = vec![room.dir.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            if p.is_dir() && e.file_name() != "data" {
                stack.push(p);
            } else if e.metadata().is_ok_and(|m| m.len() > MAX_SHOW)
                && p.extension()
                    .is_some_and(|x| ["ans", "txt", "asc", "nfo"].contains(&x.to_str().unwrap_or("")))
            {
                big.push(p.strip_prefix(&room.dir).unwrap_or(&p).display().to_string());
            }
        }
    }
    for b in &big {
        println!("warn  {b} is over 256 KiB, show() and read() refuse it (offer() still works)");
    }

    // A short visit with no keys: the welcome screen must not fail.
    let visit =
        room.visit(Visitor { name: "tester".into(), fingerprint: "0000".into(), country: "IT".into() })?;
    let started = Instant::now();
    let (mut bytes, mut failed) = (0usize, None);
    while let Some(left) = Duration::from_secs(2).checked_sub(started.elapsed()) {
        match visit.output.recv_timeout(left) {
            Ok(Out::Bytes(b)) => {
                let text = String::from_utf8_lossy(&b);
                if let Some(i) = text.find("[room stopped: ") {
                    failed = Some(
                        text[i + 15..].trim_end().trim_end_matches(['\x1b', '[', '0', 'm', ']']).to_string(),
                    );
                }
                bytes += b.len();
            }
            Ok(Out::Debug(d)) => println!("debug {d}"),
            Ok(Out::Offer { reply, .. }) => {
                let _ = reply.send(false);
            }
            Ok(Out::Page(text)) => println!("info  the room paged the sysop: {text}"),
            Err(_) => break,
        }
    }
    drop(visit.keys);
    if let Some(why) = failed {
        eprintln!("error {why}");
        if why.contains("Function not found") {
            eprintln!("hint  check the spelling and the arguments, the room functions are in SPEC.md");
        }
        if let Some(line) =
            why.split("line ").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
            && let Ok(n) = line.parse::<usize>()
        {
            let col = why
                .split("position ")
                .nth(1)
                .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|c| c.parse().ok())
                .unwrap_or(1);
            let file = program.file_of_error(&why);
            eprintln!("in    {file}");
            show_line(text_of(file), n, col);
        }
        bail!("the room stopped during the test visit");
    }
    println!("ok    a test visit ran for 2 seconds and drew {bytes} bytes without errors");
    println!("      now try it with: antwire room {}", dir.display());
    Ok(())
}

/// Back-tick strings keep escapes as they are: a common surprise.
fn warn_escapes(file: &str, script: &str) {
    for (i, line) in script.lines().enumerate() {
        let mut inside = false;
        let mut start = 0;
        for (j, c) in line.char_indices() {
            if c == '`' {
                if inside && ["\\n", "\\x1b", "\\r", "\\t"].iter().any(|e| line[start..j].contains(e)) {
                    println!(
                        "warn  {file}:{}: an escape inside `...` is printed as it is, use a \"...\" string",
                        i + 1
                    );
                }
                inside = !inside;
                start = j;
            }
        }
    }
}

/// Prints a line of the script with a mark under the column.
fn show_line(script: &str, line: usize, col: usize) {
    if let Some(text) = line.checked_sub(1).and_then(|i| script.lines().nth(i)) {
        eprintln!("{line:5} | {text}");
        eprintln!("      | {}^", " ".repeat(col.saturating_sub(1)));
    }
}

fn kv_load(path: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once(" = ").map(|(k, v)| (k.to_string(), v.to_string()))).collect()
}

/// Runs one visit until the script ends, the visitor leaves or a limit hits.
fn run(room: &Arc<Room>, who: Visitor, visit: u64, keys: Receiver<String>, out: Sender<Out>) -> Result<()> {
    let scripts = scripts(&room.dir)?;

    // Shared state of this visit. The engine lives in this thread only.
    let ops = Arc::new(AtomicU64::new(0));
    let ops_base = Rc::new(Cell::new(0u64));
    let written = Rc::new(Cell::new(0usize));
    let writes = Rc::new(Cell::new(0u32));
    let said_bye = Rc::new(Cell::new(false));
    let last_key = Rc::new(Cell::new(Instant::now()));
    let keys = Rc::new(keys);

    let mut engine = new_engine();
    {
        let out = out.clone();
        engine.on_debug(move |text, _, pos| {
            let at =
                if pos.is_none() { String::new() } else { format!("line {}: ", pos.line().unwrap_or(0)) };
            let _ = out.send(Out::Debug(format!("{at}{text}")));
        });
    }

    // Operations are counted between two waits for input.
    {
        let ops = Arc::clone(&ops);
        let base = Rc::clone(&ops_base);
        engine.on_progress(move |n| {
            ops.store(n, Ordering::Relaxed);
            (n.saturating_sub(base.get()) > MAX_OPS)
                .then(|| "too much work without waiting for the visitor".into())
        });
    }

    // Output, with its own limit between waits.
    let mirror = Mirror::new();
    let emit: Emit = {
        let out = out.clone();
        let mirror = mirror.clone();
        let written = Rc::clone(&written);
        Rc::new(move |s: &str| {
            let s = crlf(s);
            written.set(written.get() + s.len());
            if written.get() > MAX_OUTPUT {
                return Err("too much output without waiting for the visitor".into());
            }
            mirror.write(s.as_bytes());
            out.send(Out::Bytes(s.into_bytes())).map_err(|_| "visitor left".into())
        })
    };
    {
        let out = out.clone();
        let mirror = mirror.clone();
        let written = Rc::clone(&written);
        engine.on_print(move |s| {
            let s = crlf(s);
            written.set(written.get() + s.len());
            if written.get() <= MAX_OUTPUT {
                mirror.write(s.as_bytes());
                let _ = out.send(Out::Bytes(s.into_bytes()));
            }
        });
    }

    // Waiting for a key resets the work and output budgets.
    let wait_key: Rc<dyn Fn() -> Fallible<String>> = {
        let keys = Rc::clone(&keys);
        let ops = Arc::clone(&ops);
        let base = Rc::clone(&ops_base);
        let written = Rc::clone(&written);
        let last_key = Rc::clone(&last_key);
        Rc::new(move || {
            let k = keys.recv_timeout(IDLE).map_err(|e| match e {
                RecvTimeoutError::Timeout => Box::<EvalAltResult>::from("idle for too long"),
                RecvTimeoutError::Disconnected => "visitor left".into(),
            })?;
            base.set(ops.load(Ordering::Relaxed));
            written.set(0);
            last_key.set(Instant::now());
            Ok(k)
        })
    };

    let e = Rc::clone(&emit);
    engine.register_fn("cls", move || e("\x1b[0m\x1b[2J\x1b[H"));
    let e = Rc::clone(&emit);
    engine.register_fn("at", move |x: i64, y: i64| {
        e(&format!("\x1b[{};{}H", y.clamp(1, 999), x.clamp(1, 999)))
    });
    let e = Rc::clone(&emit);
    engine.register_fn("color", move |fg: &str| match sgr(fg, false) {
        Some(c) => e(&format!("\x1b[0;{c}m")),
        None => Err(format!("unknown color {fg}").into()),
    });
    let e = Rc::clone(&emit);
    engine.register_fn("color", move |fg: &str, bg: &str| match (sgr(fg, false), sgr(bg, true)) {
        (Some(f), Some(b)) => e(&format!("\x1b[0;{f};{b}m")),
        _ => Err(format!("unknown color {fg} or {bg}").into()),
    });
    {
        let e = Rc::clone(&emit);
        let room = Arc::clone(room);
        engine.register_fn("show", move |file: &str| {
            let path = room.inside(file)?;
            let size = std::fs::metadata(&path).map_err(|_| format!("no file {file}"))?.len();
            if size > MAX_SHOW {
                return Err(format!("{file} is too large to show").into());
            }
            let bytes = std::fs::read(&path).map_err(|_| format!("cannot read {file}"))?;
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            match ext.as_str() {
                "cept" => e(&crate::cept::to_ansi(&bytes)),
                "vdt" => e(&crate::cept::minitel_to_ansi(&bytes)),
                _ => e(&cp437::to_utf8(&bytes)),
            }
        });
    }
    let k = Rc::clone(&wait_key);
    engine.register_fn("key", move || k());
    {
        // A key, or "" after `ms` milliseconds. For animations: each wait
        // gives back a little work and output budget, a key all of it.
        let keys = Rc::clone(&keys);
        let ops = Arc::clone(&ops);
        let base = Rc::clone(&ops_base);
        let written = Rc::clone(&written);
        let last_key = Rc::clone(&last_key);
        #[cfg(test)]
        let (room, last_wait) = (Arc::clone(room), Cell::new(0u64));
        engine.register_fn("wait", move |ms: i64| -> Fallible<String> {
            #[cfg(test)]
            {
                let now = ops.load(Ordering::Relaxed);
                room.step_ops.fetch_max(now - last_wait.replace(now), Ordering::Relaxed);
            }
            let ms = ms.clamp(20, 10_000) as u64;
            if last_key.get().elapsed() > IDLE {
                return Err("idle for too long".into());
            }
            match keys.recv_timeout(Duration::from_millis(ms)) {
                Ok(key) => {
                    // Count it as a key, with the full budget back.
                    base.set(ops.load(Ordering::Relaxed));
                    written.set(0);
                    last_key.set(Instant::now());
                    Ok(key)
                }
                Err(RecvTimeoutError::Timeout) => {
                    let now = ops.load(Ordering::Relaxed);
                    base.set((base.get() + ms * OPS_PER_MS).min(now));
                    written.set(written.get().saturating_sub(ms as usize * BYTES_PER_MS));
                    Ok(String::new())
                }
                Err(RecvTimeoutError::Disconnected) => Err("visitor left".into()),
            }
        });
    }
    {
        // A text file of the room as lines, for paging.
        let room = Arc::clone(room);
        engine.register_fn("read", move |file: &str| -> Fallible<Array> {
            let path = room.inside(file)?;
            let size = std::fs::metadata(&path).map_err(|_| format!("no file {file}"))?.len();
            if size > MAX_SHOW {
                return Err(format!("{file} is too large to read").into());
            }
            let bytes = std::fs::read(&path).map_err(|_| format!("cannot read {file}"))?;
            let text = cp437::to_utf8(&bytes);
            Ok(text
                .lines()
                .take(MAX_ITEMS)
                .map(|l| Dynamic::from(l.trim_end_matches('\r').to_string()))
                .collect())
        });
    }
    {
        let room = Arc::clone(room);
        engine.register_fn("sysop", move || {
            let mut m = Map::new();
            m.insert("name".into(), room.sysop.lock().unwrap().clone().into());
            m.insert("here".into(), room.sysop_here.load(Ordering::Relaxed).into());
            m
        });
    }
    {
        // One line for the sysop. True when the sysop is at the keyboard
        // and got it. False when away or over the limits: the script can
        // then keep the message with `append`.
        let out = out.clone();
        let room = Arc::clone(room);
        let fingerprint = who.fingerprint.clone();
        engine.register_fn("page", move |text: &str| -> Fallible<bool> {
            let text: String =
                text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(PAGE_LEN).collect();
            let text = text.trim().to_string();
            if text.is_empty() || !room.pager.lock().unwrap().allow(&fingerprint, Instant::now()) {
                return Ok(false);
            }
            out.send(Out::Page(text)).map_err(|_| "visitor left")?;
            Ok(room.sysop_here.load(Ordering::Relaxed) && room.pages.lock().unwrap().is_some())
        });
    }
    {
        let k = Rc::clone(&wait_key);
        let e = Rc::clone(&emit);
        let mirror = mirror.clone();
        engine.register_fn("input", move |prompt: &str, max: i64| -> Result<String, Box<EvalAltResult>> {
            let max = max.clamp(1, MAX_LINE as i64) as usize;
            e(prompt)?;
            let mut editor = Editor::new(&*e, &mirror, max)?;
            loop {
                match k()?.as_str() {
                    "enter" => return editor.finish(),
                    key => editor.key(key)?,
                }
            }
        });
    }
    {
        let room = Arc::clone(room);
        let writes = Rc::clone(&writes);
        engine.register_fn("append", move |file: &str, line: &str| -> Result<(), Box<EvalAltResult>> {
            if writes.get() >= MAX_WRITES {
                return Err("too many writes in this visit".into());
            }
            let line: String = line.chars().filter(|c| !c.is_control()).collect();
            if line.len() > MAX_LINE {
                return Err("line too long".into());
            }
            let path = room.data(file)?;
            let mut usage = room.data_lock.lock().unwrap();
            let used = usage.get_or_insert_with(|| Usage::of(&room.data));
            let add = line.len() as u64 + 1;
            let (mut size, mut new) = match std::fs::metadata(&path) {
                Ok(m) => (m.len(), false),
                Err(_) if used.files >= MAX_DATA_FILES => {
                    return Err(
                        format!("the room has {MAX_DATA_FILES} data files, no room for {file}").into()
                    );
                }
                Err(_) => (0, true),
            };
            // A full .log becomes .log.1, in place of the older one: a log
            // never takes more than two files.
            if size + add > MAX_DATA_FILE && file.ends_with(".log") {
                let old = path.with_file_name(format!("{file}.1"));
                match std::fs::metadata(&old) {
                    Ok(m) => used.bytes = used.bytes.saturating_sub(m.len()),
                    Err(_) => used.files += 1,
                }
                std::fs::rename(&path, &old).map_err(|_| format!("cannot turn {file} over"))?;
                used.files -= 1;
                (size, new) = (0, true);
            }
            if size + add > MAX_DATA_FILE {
                return Err(format!("{file} is full").into());
            }
            if used.bytes + add > MAX_DATA_BYTES {
                return Err("the data of the room is full".into());
            }
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|_| format!("cannot write {file}"))?;
            writeln!(f, "{line}").map_err(|_| format!("cannot write {file}"))?;
            used.files += usize::from(new);
            used.bytes += add;
            writes.set(writes.get() + 1);
            Ok(())
        });
    }
    {
        let room = Arc::clone(room);
        engine.register_fn("lines", move |file: &str, n: i64| -> Result<Array, Box<EvalAltResult>> {
            let path = room.data(file)?;
            let n = n.clamp(0, 1000) as usize;
            let mut found = tail(&path, n);
            let mut left = MAX_LIST;
            let fit = found.iter().rev().take_while(|l| {
                let fits = l.len() <= left;
                left = left.saturating_sub(l.len());
                fits
            });
            let skip = found.len() - fit.count();
            Ok(found.drain(skip..).map(Dynamic::from).collect())
        });
    }
    {
        // The lines added to a data file since byte `pos`, like tail -f.
        // A negative pos starts at the end: only what comes later.
        let room = Arc::clone(room);
        engine.register_fn("since", move |file: &str, pos: i64| -> Fallible<Map> {
            use std::io::{Read, Seek, SeekFrom};
            let path = room.data(file)?;
            let mut m = Map::new();
            let mut found = Array::new();
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            // A file that got shorter was replaced: read it from the start.
            let mut next = if pos < 0 {
                len
            } else if pos as u64 > len {
                0
            } else {
                pos as u64
            };
            if next < len
                && let Ok(mut f) = std::fs::File::open(&path)
            {
                let mut buf = Vec::new();
                f.seek(SeekFrom::Start(next)).map_err(|_| format!("cannot read {file}"))?;
                f.take(MAX_LIST as u64).read_to_end(&mut buf).map_err(|_| format!("cannot read {file}"))?;
                // Only whole lines: a line still being written waits.
                let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
                for l in String::from_utf8_lossy(&buf[..end]).lines().take(MAX_ITEMS) {
                    found.push(Dynamic::from(l.to_string()));
                }
                next += end as u64;
            }
            m.insert("lines".into(), found.into());
            m.insert("next".into(), (next as i64).into());
            Ok(m)
        });
    }
    {
        // Takes the lowest free number in `place`, 0 when all `max` are
        // taken. Asking again returns the same number.
        let room = Arc::clone(room);
        let who = who.clone();
        engine.register_fn("join", move |place: &str, max: i64| -> i64 {
            let max = max.clamp(1, MAX_SEATS);
            let mut seats = room.seats.lock().unwrap();
            if let Some(s) = seats.iter().find(|s| s.visit == visit && s.place == place) {
                return s.number;
            }
            let taken: Vec<i64> = seats.iter().filter(|s| s.place == place).map(|s| s.number).collect();
            match (1..=max).find(|n| !taken.contains(n)) {
                Some(number) => {
                    seats.push(Seat { place: place.to_string(), number, visit, who: who.clone() });
                    number
                }
                None => 0,
            }
        });
    }
    {
        // Who sits in `place`: maps with number, name and country.
        let room = Arc::clone(room);
        engine.register_fn("who", move |place: &str| -> Array {
            let mut seats: Vec<Map> = room
                .seats
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.place == place)
                .map(|s| {
                    let mut m = Map::new();
                    m.insert("number".into(), s.number.into());
                    m.insert("name".into(), s.who.name.clone().into());
                    m.insert("country".into(), s.who.country.clone().into());
                    m
                })
                .collect();
            seats.sort_by_key(|m| m.get("number").and_then(|n| n.as_int().ok()).unwrap_or(0));
            seats.into_iter().map(Dynamic::from).collect()
        });
    }
    {
        let room = Arc::clone(room);
        engine.register_fn("leave", move |place: &str| {
            room.seats.lock().unwrap().retain(|s| !(s.visit == visit && s.place == place));
        });
    }
    {
        let room = Arc::clone(room);
        engine.register_fn("get", move |key: &str| -> Result<String, Box<EvalAltResult>> {
            let path = room.data("kv.ini")?;
            Ok(kv_load(&path).into_iter().find(|(k, _)| k == key).map(|(_, v)| v).unwrap_or_default())
        });
    }
    {
        let room = Arc::clone(room);
        let writes = Rc::clone(&writes);
        engine.register_fn("set", move |key: &str, value: &str| -> Result<(), Box<EvalAltResult>> {
            if writes.get() >= MAX_WRITES {
                return Err("too many writes in this visit".into());
            }
            let key_ok = !key.is_empty()
                && key.len() <= MAX_KEY
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            if !key_ok {
                return Err(format!("bad key {key}").into());
            }
            let value: String = value.chars().filter(|c| !c.is_control()).collect();
            if value.len() > MAX_VALUE {
                return Err("value too long".into());
            }
            let path = room.data("kv.ini")?;
            let _guard = room.data_lock.lock().unwrap();
            let mut kv = kv_load(&path);
            kv.retain(|(k, _)| k != key);
            if kv.len() >= MAX_KEYS {
                return Err("the key/value store is full".into());
            }
            kv.push((key.to_string(), value));
            let text: String = kv.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
            std::fs::write(&path, text).map_err(|_| "cannot write kv.ini")?;
            writes.set(writes.get() + 1);
            Ok(())
        });
    }
    {
        let room = Arc::clone(room);
        engine.register_fn("files", move |dir: &str| -> Result<Array, Box<EvalAltResult>> {
            let path = if dir.is_empty() || dir == "." { room.dir.clone() } else { room.inside(dir)? };
            let mut names: Vec<String> = std::fs::read_dir(path)
                .map_err(|_| format!("no folder {dir}"))?
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            names.truncate(MAX_ITEMS);
            Ok(names.into_iter().map(Dynamic::from).collect())
        });
    }
    {
        // Waits until the visitor declined or received the file. Like a key,
        // that resets the work and output budgets.
        let room = Arc::clone(room);
        let out = out.clone();
        let ops = Arc::clone(&ops);
        let base = Rc::clone(&ops_base);
        let written = Rc::clone(&written);
        engine.register_fn("offer", move |file: &str| -> Fallible<bool> {
            let path = room.inside(file)?;
            if !path.is_file() {
                return Err(format!("no file {file}").into());
            }
            let (reply, answer) = std::sync::mpsc::channel();
            out.send(Out::Offer { path, reply }).map_err(|_| "visitor left")?;
            let ok = answer.recv_timeout(IDLE).unwrap_or(false);
            base.set(ops.load(Ordering::Relaxed));
            written.set(0);
            Ok(ok)
        });
    }
    {
        let who = who.clone();
        engine.register_fn("user", move || {
            let mut m = Map::new();
            m.insert("name".into(), who.name.clone().into());
            m.insert("fingerprint".into(), who.fingerprint.clone().into());
            m.insert("country".into(), who.country.clone().into());
            m
        });
    }
    engine.register_fn("now", || {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
    });
    engine.register_fn("date", |t: i64| {
        let d = crate::calendar::date(t);
        let mut m = Map::new();
        for (k, v) in [
            ("year", d.year),
            ("month", d.month),
            ("day", d.day),
            ("hour", d.hour),
            ("minute", d.minute),
            ("second", d.second),
            ("weekday", d.weekday),
        ] {
            m.insert(k.into(), v.into());
        }
        m
    });
    engine.register_fn("time", |y: i64, mo: i64, d: i64| -> Result<i64, Box<EvalAltResult>> {
        crate::calendar::time(y, mo, d, 0, 0, 0).map_err(|e| e.into())
    });
    engine.register_fn(
        "time",
        |y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64| -> Result<i64, Box<EvalAltResult>> {
            crate::calendar::time(y, mo, d, h, mi, s).map_err(|e| e.into())
        },
    );
    engine.register_fn("days_in_month", |y: i64, mo: i64| -> Result<i64, Box<EvalAltResult>> {
        if !(1..=12).contains(&mo) {
            return Err(format!("month {mo} is not from 1 to 12").into());
        }
        Ok(crate::calendar::days_in_month(y, mo))
    });
    engine.register_fn("random", |min: i64, max: i64| -> Result<i64, Box<EvalAltResult>> {
        if min > max {
            return Err(format!("random({min}, {max}): min is larger than max").into());
        }
        Ok(rand::random_range(min..=max))
    });
    {
        let said_bye = Rc::clone(&said_bye);
        engine.register_fn("bye", move || -> Result<(), Box<EvalAltResult>> {
            said_bye.set(true);
            Err("bye".into())
        });
    }

    let program = compile(&engine, &scripts).map_err(|b| anyhow::anyhow!("{b}"))?;
    let result = engine.call_fn::<Dynamic>(&mut Scope::new(), &program.ast, "main", ());
    match result {
        Ok(_) => Ok(()),
        Err(_) if said_bye.get() => Ok(()),
        Err(e) if e.to_string().contains("visitor left") => Ok(()),
        Err(e) if matches!(*e, EvalAltResult::ErrorTerminated(..)) => {
            Err(anyhow::anyhow!("too much work without waiting for the visitor"))
        }
        Err(e) => {
            let e = e.to_string();
            match program.file_of_error(&e) {
                "main.rhai" => Err(anyhow::anyhow!("{e}")),
                file => Err(anyhow::anyhow!("{file}: {e}")),
            }
        }
    }
}

// ---------------------------------------------------------------- over the network

use crate::files::{Event, Transfers, human, progress_line};
use crate::proto::{Kind, MAX_CHUNK, Msg, Session};
use crate::term::Feed;
use pheromone::{Node, Peer};

/// Flood control for the keys of one remote visitor: a token bucket.
struct Flood {
    tokens: f64,
    last: Instant,
    dropped: u32,
}

enum KeyVerdict {
    Pass,
    Drop,
    /// Too many keys dropped: the visitor is flooding.
    Flooding,
}

impl Flood {
    fn new(now: Instant) -> Flood {
        Flood { tokens: KEY_BURST, last: now, dropped: 0 }
    }

    fn check(&mut self, key: &str, now: Instant) -> KeyVerdict {
        let secs = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + secs * KEY_RATE).min(KEY_BURST);
        self.last = now;
        if key.len() <= MAX_KEY && self.tokens >= 1.0 {
            self.tokens -= 1.0;
            return KeyVerdict::Pass;
        }
        self.drop_one()
    }

    /// A key that never reached the script, refused here or by a full queue.
    fn drop_one(&mut self) -> KeyVerdict {
        self.dropped += 1;
        if self.dropped >= FLOOD_DROPS { KeyVerdict::Flooding } else { KeyVerdict::Drop }
    }
}

/// Hosts one remote visitor until either side leaves.
pub fn host(node: &Arc<Node>, room: &Arc<Room>, conn: Session) {
    let Session { tx, mut rx, peer, .. } = conn;
    let who = Visitor {
        name: node.display(&peer),
        fingerprint: pheromone::fingerprint(&peer.key),
        country: node.country_of(peer.key.as_bytes()),
    };
    let name = who.name.clone();
    let from = crate::chat::caller(node, &peer);
    let key = *peer.key.as_bytes();
    let visit = match room.visit(who) {
        Ok(v) => v,
        Err(e) => {
            let _ = tx.send(&Msg::Close(one_line(&e)));
            return;
        }
    };
    room.guests.lock().unwrap().push((key, tx.clone()));
    crate::visitors::entered(&pheromone::fingerprint(&peer.key), &name);
    node.log(&format!("{name} entered the room, {} in the room", room.visitors()));
    // Empty too, so a visitor forgets a title the room dropped.
    let _ = tx.send(&Msg::BbsTitle(room.title.lock().unwrap().clone()));
    // The host only sends files: rooms never receive uploads.
    let transfers = Transfers::new(tx.clone(), std::env::temp_dir(), |_| {});
    // A visitor whose network died sends nothing and closes nothing: ping
    // it and give up after a silence, so its seat and thread are freed.
    let alive = Arc::new(AtomicBool::new(true));
    let (ping_tx, ping_alive) = (tx.clone(), Arc::clone(&alive));
    std::thread::spawn(move || {
        while ping_alive.load(Ordering::Relaxed) {
            std::thread::sleep(SESSION_PING);
            if !ping_alive.load(Ordering::Relaxed) || ping_tx.send(&Msg::Ping).is_err() {
                break;
            }
        }
    });
    let _ = rx.set_timeout(Some(SESSION_TIMEOUT));
    let (keys, t, tx_in) = (visit.keys, Arc::clone(&transfers), tx.clone());
    let (flood_name, flood_node) = (name.clone(), Arc::clone(node));
    std::thread::spawn(move || {
        let mut flood = Flood::new(Instant::now());
        loop {
            match rx.recv() {
                Ok(Msg::BbsKey(k)) => {
                    let verdict = match flood.check(&k, Instant::now()) {
                        KeyVerdict::Pass => match keys.try_send(k) {
                            Ok(()) => KeyVerdict::Pass,
                            Err(TrySendError::Full(_)) => flood.drop_one(),
                            Err(TrySendError::Disconnected(_)) => break,
                        },
                        v => v,
                    };
                    if let KeyVerdict::Flooding = verdict {
                        flood_node.log(&format!("{flood_name} sent away for flooding"));
                        let _ = tx_in.send(&Msg::Close("flooding".into()));
                        break;
                    }
                }
                Ok(Msg::FileOffer { id, .. }) => {
                    let _ = tx_in.send(&Msg::FileReject { id });
                }
                Ok(Msg::Close(_)) | Err(_) => break,
                Ok(m) => {
                    t.handle(&m);
                }
            }
        }
        t.cancel_all();
    });
    'visit: for out in visit.output {
        match out {
            Out::Bytes(chunk) => {
                for part in chunk.chunks(MAX_CHUNK) {
                    if tx.send(&Msg::BbsOut(part.to_vec())).is_err() {
                        break 'visit;
                    }
                }
            }
            Out::Offer { path, reply } => {
                if transfers.offer(&path, Some(reply.clone())).is_err() {
                    let _ = reply.send(false);
                }
            }
            Out::Page(text) => {
                node.log(&format!("page from {from}: {text}"));
                if let Some(to) = room.pages.lock().unwrap().as_ref() {
                    let page = Page { from: from.clone(), key, text, invite: tx.clone() };
                    let _ = to.send(page);
                }
            }
            // Debug notes are for the author trying the room, not visitors.
            Out::Debug(_) => {}
        }
    }
    alive.store(false, Ordering::Relaxed);
    {
        // One entry: the same node may be here twice.
        let mut guests = room.guests.lock().unwrap();
        if let Some(i) = guests.iter().position(|(k, t)| *k == key && t.same(&tx)) {
            guests.swap_remove(i);
        }
    }
    // The visit thread counts the visitor out before it closes the output.
    node.log(&format!("{name} left the room, {} in the room", room.visitors()));
    let _ = tx.send(&Msg::Close("bye".into()));
    // Wakes the reader thread if the visitor is still connected.
    tx.shutdown();
}

/// Asks on the terminal whether to trust a first contact by address.
fn ask_trust(peer: &Peer) -> bool {
    use std::io::Write;
    eprintln!(
        "First contact with {}.",
        pheromone::clean(&pheromone::handle(&peer.name, peer.key.as_bytes()))
    );
    eprintln!("Fingerprint: {}", pheromone::fingerprint(&peer.key));
    eprint!("Compare it with the other person, then trust it? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("y")
}

/// Visits the room of another node. Files the room offers are asked about
/// in the status line and saved in the downloads folder.
pub fn visit_remote(node: &Node, target: &str, downloads: &Path) -> Result<()> {
    let conn = crate::proto::open(node, target, Kind::Bbs, ask_trust)?;
    let host = node.display(&conn.peer);
    let fingerprint = pheromone::fingerprint(&conn.peer.key);
    let title = format!("{host} BBS");
    let Session { tx, mut rx, .. } = conn;
    let (feed_tx, feed_rx) = std::sync::mpsc::channel::<Feed>();
    let (key_tx, key_rx) = std::sync::mpsc::sync_channel::<String>(KEY_QUEUE);
    let (ev_tx, ev_rx) = std::sync::mpsc::channel::<Event>();
    let ev_tx = Mutex::new(ev_tx);
    let transfers = Transfers::new(tx.clone(), downloads.to_path_buf(), move |e| {
        let _ = ev_tx.lock().unwrap().send(e);
    });

    let (feed, t) = (feed_tx.clone(), Arc::clone(&transfers));
    std::thread::spawn(move || {
        for e in ev_rx {
            let note = match e {
                Event::Offered { id, name, size } => {
                    let (answer, decided) = std::sync::mpsc::channel();
                    let question = format!("Download {name} ({})?", human(size));
                    let _ = feed.send(Feed::Ask { question, answer });
                    let t = Arc::clone(&t);
                    std::thread::spawn(move || {
                        let _ = if decided.recv().unwrap_or(false) { t.accept(id) } else { t.reject(id) };
                    });
                    continue;
                }
                Event::Progress { name, sending, done, total, bps } => {
                    progress_line(&name, sending, done, total, bps)
                }
                Event::Resumed { name, from, .. } => format!("Resuming {name} from {}", human(from)),
                Event::Received { name, path, .. } => format!("{name} saved as {}", path.display()),
                Event::Failed { name, reason } => format!("{name}: {reason}"),
                Event::Sent { .. } | Event::Rejected { .. } => continue,
            };
            let _ = feed.send(Feed::Status(note));
        }
    });

    let (t, pong) = (Arc::clone(&transfers), tx.clone());
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if t.handle(&msg) {
                continue;
            }
            match msg {
                Msg::BbsOut(b) => {
                    if feed_tx.send(Feed::Bytes(b)).is_err() {
                        break;
                    }
                }
                Msg::BbsTitle(t) => crate::titles::remember(&fingerprint, &t),
                Msg::BbsChat => {
                    let note =
                        format!("The sysop of {host} invites you to chat: that needs the antwire interface");
                    let _ = feed_tx.send(Feed::Status(note));
                }
                Msg::Ping => {
                    let _ = pong.send(&Msg::Pong);
                }
                Msg::Close(_) => break,
                _ => {}
            }
        }
        let _ = feed_tx.send(Feed::End);
    });
    let sender = std::thread::spawn(move || {
        for k in key_rx {
            if tx.send(&Msg::BbsKey(k)).is_err() {
                return;
            }
        }
        let _ = tx.send(&Msg::Close("left".into()));
    });
    let shown = crate::term::view(feed_rx, key_tx, &title);
    transfers.cancel_all();
    let _ = sender.join();
    shown
}

/// Tries a room folder locally, without any network. Offered files are
/// asked about but not copied.
pub fn try_local(dir: &Path, who: Visitor) -> Result<()> {
    let room = Room::open(dir)?;
    // Trying your own room: you are its sysop, away from the keyboard.
    room.set_sysop(&who.name);
    let visit = room.visit(who)?;
    let (feed_tx, feed_rx) = std::sync::mpsc::channel();
    let output = visit.output;
    std::thread::spawn(move || {
        for out in output {
            let f = match out {
                Out::Bytes(b) => Feed::Bytes(b),
                Out::Offer { path, reply } => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let question =
                        format!("Download {name} ({})? Local test, nothing is copied.", human(size));
                    Feed::Ask { question, answer: reply }
                }
                Out::Page(text) => Feed::Status(format!("page(): the sysop gets \"{text}\"")),
                Out::Debug(text) => Feed::Status(format!("debug: {text}")),
            };
            if feed_tx.send(f).is_err() {
                return;
            }
        }
        let _ = feed_tx.send(Feed::End);
    });
    crate::term::view(feed_rx, visit.keys, "local room test")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct TestRoom(pub PathBuf);
    impl Drop for TestRoom {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn room(name: &str, script: &str) -> (TestRoom, Arc<Room>) {
        let dir = std::env::temp_dir().join(format!("antwire-room-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rhai"), script).unwrap();
        std::fs::write(dir.join("hello.ans"), b"\x1b[1m\xdb\xdb hello\x1a SAUCE").unwrap();
        let r = Room::open(&dir).unwrap();
        (TestRoom(dir), r)
    }

    #[test]
    fn tail_reads_only_the_end() {
        let (t, _r) = room("tail", "fn main() {}");
        let f = t.0.join("log.txt");
        assert!(tail(&f, 3).is_empty(), "a missing file has no lines");
        let text: String = (0..5000).map(|i| format!("line {i} àè\n")).collect();
        std::fs::write(&f, &text).unwrap();
        assert_eq!(tail(&f, 3), ["line 4997 àè", "line 4998 àè", "line 4999 àè"]);
        assert_eq!(tail(&f, 1000).len(), 1000);
        assert_eq!(tail(&f, 1000)[0], "line 4000 àè");
        assert!(tail(&f, 0).is_empty());
        std::fs::write(&f, "a\nb\nlast without end").unwrap();
        assert_eq!(tail(&f, 2), ["b", "last without end"]);
        assert_eq!(tail(&f, 10), ["a", "b", "last without end"]);
        std::fs::write(&f, "\n\nx\n").unwrap();
        assert_eq!(tail(&f, 3), ["", "", "x"]);
    }

    #[test]
    fn a_full_log_turns_over() {
        let (t, r) = room("turn", "fn main() {}");
        let data = t.0.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let line = "x".repeat(1000);
        std::fs::write(data.join("chat.log"), format!("{line}\n").repeat(1048)).unwrap();
        std::fs::write(data.join("chat.log.1"), "the oldest\n").unwrap();
        std::fs::write(data.join("book.txt"), format!("{line}\n").repeat(1048)).unwrap();
        let script = r#"fn main() { append("chat.log", "new"); print("ok"); append("book.txt", "more"); }"#;
        std::fs::write(t.0.join("main.rhai"), script).unwrap();
        let out = play(&r, &[]);
        assert!(out.contains("ok") && out.contains("book.txt is full"), "{out}");
        assert_eq!(std::fs::read_to_string(data.join("chat.log")).unwrap(), "new\n");
        assert_eq!(std::fs::metadata(data.join("chat.log.1")).unwrap().len(), 1001 * 1048);
    }

    #[test]
    fn the_data_folder_has_a_limit_of_files() {
        let (t, r) = room("files", "fn main() {}");
        let data = t.0.join("data");
        std::fs::create_dir_all(&data).unwrap();
        for i in 0..MAX_DATA_FILES - 1 {
            std::fs::write(data.join(format!("f{i}.txt")), "").unwrap();
        }
        let script = r#"fn main() { append("one.txt", "a"); append("one.txt", "b"); print("ok"); append("two.txt", "c"); }"#;
        std::fs::write(t.0.join("main.rhai"), script).unwrap();
        let out = play(&r, &[]);
        assert!(out.contains("ok") && out.contains("data files"), "{out}");
        assert_eq!(std::fs::read_to_string(data.join("one.txt")).unwrap(), "a\nb\n");
        assert!(!data.join("two.txt").exists());
    }

    fn who() -> Visitor {
        Visitor { name: "alice".into(), fingerprint: "1234".into(), country: "IT".into() }
    }

    /// Feeds keys, returns everything the room wrote.
    fn play(room: &Arc<Room>, keys: &[&str]) -> String {
        play_as(room, who(), keys)
    }

    fn play_as(room: &Arc<Room>, who: Visitor, keys: &[&str]) -> String {
        let v = room.visit(who).unwrap();
        // Keys typed after the room ended go nowhere, as for a real visitor.
        for k in keys {
            let _ = v.keys.send(k.to_string());
        }
        drop(v.keys);
        let mut out = Vec::new();
        while let Ok(o) = v.output.recv_timeout(Duration::from_secs(10)) {
            match o {
                Out::Bytes(b) => out.extend(b),
                Out::Offer { path, reply } => {
                    out.extend(format!("[offer {}]", path.file_name().unwrap().to_string_lossy()).bytes());
                    let _ = reply.send(true);
                }
                Out::Page(t) => out.extend(format!("[page {t}]").bytes()),
                Out::Debug(d) => out.extend(format!("[debug {d}]").bytes()),
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn waiting_reading_and_the_sysop() {
        let (t, r) = room(
            "wait",
            r#"
            fn main() {
                let quiet = wait(30);
                print("[" + quiet + "]");
                let lines = read("notes.txt");
                print(`${lines.len()} ${lines[1]}|`);
                let s = sysop();
                print(s.name + " " + s.here + "|");
                print(`${page("hi\nsysop")}|`);
                print(`${page("again")}|`);
                print("[" + wait(5000) + "]");
            }
            "#,
        );
        std::fs::write(t.0.join("notes.txt"), "one\r\ntwo\nthree\n").unwrap();
        r.set_sysop("carol");
        r.set_sysop_here(true);
        // The key arrives only after the first wait timed out.
        let v = r.visit(who()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        v.keys.send("x".into()).unwrap();
        let mut out = Vec::new();
        while let Ok(o) = v.output.recv_timeout(Duration::from_secs(10)) {
            match o {
                Out::Bytes(b) => out.extend(b),
                Out::Page(t) => out.extend(format!("[page {t}]").bytes()),
                Out::Offer { .. } | Out::Debug(_) => {}
            }
        }
        let out = String::from_utf8(out).unwrap();
        // Not at the interface: the page is logged, the script learns it
        // did not reach anyone. The second one is over the limit.
        assert_eq!(out, "[]3 two|carol true|[page hi sysop]false|false|[x]");
    }

    /// Like `play` but the visitor stays, so `wait` times out.
    fn watch(room: &Arc<Room>) -> String {
        let v = room.visit(who()).unwrap();
        let mut out = Vec::new();
        while let Ok(o) = v.output.recv_timeout(Duration::from_secs(10)) {
            if let Out::Bytes(b) = o {
                out.extend(b);
            }
        }
        drop(v.keys);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn reading_what_is_new() {
        let (_t, r) = room(
            "since",
            r#"
            fn main() {
                append("log.txt", "old");
                let start = since("log.txt", -1);
                append("log.txt", "one");
                append("log.txt", "two");
                let got = since("log.txt", start.next);
                print(`${got.lines.len()} ${got.lines[0]} ${got.lines[1]}|`);
                print(`${since("log.txt", got.next).lines.len()}|`);
                print(`${since("log.txt", 0).lines.len()}|`);
                print(`${since("log.txt", 999999).lines.len()}`);
            }
            "#,
        );
        assert_eq!(play(&r, &[]), "2 one two|0|3|3");
    }

    /// Authors delete their own messages and topics, never those of others.
    #[test]
    fn winter_deleting() {
        let dir = std::env::temp_dir().join(format!("antwire-deleting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/winter"), &dir);
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        // Two visitors with one name: only the fingerprint counts.
        let visit = |fp: &str, typed: &str| {
            let who = Visitor { name: "ant".into(), fingerprint: fp.into(), country: "DE".into() };
            let k = keys(typed);
            let out = play_as(&r, who, &k.iter().map(String::as_str).collect::<Vec<_>>());
            assert!(out.contains("NO CARRIER") && !out.contains("room stopped"), "{out}");
            out
        };
        let data = dir.join("data");
        let topics = || std::fs::read_to_string(data.join("topics.txt")).unwrap_or_default();

        visit("1111", "mnSnow\nfirst\nqqg");
        let id = topics().split('|').next().unwrap().to_string();
        let posts = || std::fs::read_to_string(data.join(format!("p-{id}.txt"))).unwrap_or_default();
        // Nothing of 2222 here: no key to delete, D does nothing.
        let out = visit("2222", "m1dqqg");
        assert!(!out.contains("[D] delete") && !out.contains("Delete what"), "{out}");
        visit("2222", "m1ra | b\nrsecond\nqqg");
        // Its own messages only, the newest first, and not the topic.
        let out = visit("2222", "m1dtqqqg");
        assert!(out.contains("Delete what") && !out.contains("[T] the whole topic"), "{out}");
        visit("2222", "m1d2nqqqg");
        assert_eq!(posts().lines().count(), 3, "N keeps the message");
        let before = posts();
        let out = visit("2222", "m1d2yqqqg");
        assert!(out.contains("message deleted by its author"), "{out}");
        // Nothing is taken out of the file, a line is added.
        assert!(posts().starts_with(&before) && posts().contains("\ndeleted|ant 2222|"), "{}", posts());
        let out = visit("3333", "m1qqg");
        assert!(out.contains("2 posts · started") && !out.contains("a | b"), "{out}");
        assert!(out.contains("first") && out.contains("second") && out.contains("deleted by its author"));
        // The author of the topic deletes it with the replies.
        let out = visit("1111", "m1dtyqg");
        assert!(out.contains("1 message by others"), "{out}");
        assert!(topics().contains("|Snow\ndeleted|") && posts().contains("second"));
        assert!(visit("2222", "mqg").contains("No topics yet"));

        // The last message takes the topic of its author with it.
        visit("1111", "mnIce\nonly\nqqg");
        visit("1111", "m1d1yqg");
        assert!(visit("1111", "mqg").contains("No topics yet"));

        // A line that names a record of somebody else has no effect.
        visit("1111", "mnRain\nmine\nqqg");
        let id = topics().lines().last().unwrap().split('|').next().unwrap().to_string();
        let file = data.join(format!("p-{id}.txt"));
        let post = std::fs::read_to_string(&file).unwrap();
        let time = post.split('|').next().unwrap();
        std::fs::write(&file, format!("{post}deleted|ant 2222|1 {time} mine\n")).unwrap();
        assert!(visit("2222", "m1qqg").contains("mine"));
        std::fs::write(&file, format!("{post}deleted|ant 1111|1 {time} mine\n")).unwrap();
        assert!(!visit("2222", "m1qqg").contains("mine"));
    }

    #[test]
    fn numbered_seats() {
        let (_t, r) = room(
            "seats",
            r#"
            fn main() {
                print(`seat ${join("line", 2)} ${join("line", 2)}|`);
                loop {
                    let k = key();
                    if k == "leave" { leave("line"); }
                    let names = [];
                    for s in who("line") { names.push(`${s.number}:${s.name}`); }
                    print(names.reduce(|a, b| a + " " + b, "") + "|");
                }
            }
            "#,
        );
        let read = |v: &Visit| {
            let mut out = Vec::new();
            while let Ok(Out::Bytes(b)) = v.output.recv_timeout(Duration::from_millis(300)) {
                out.extend(b);
            }
            String::from_utf8(out).unwrap()
        };
        let named = |n: &str| Visitor { name: n.into(), ..who() };
        let a = r.visit(named("alice")).unwrap();
        assert_eq!(read(&a), "seat 1 1|");
        let b = r.visit(named("bob")).unwrap();
        assert_eq!(read(&b), "seat 2 2|");
        // The line is full for a third visitor.
        let c = r.visit(named("carl")).unwrap();
        assert_eq!(read(&c), "seat 0 0|");
        b.keys.send("x".into()).unwrap();
        assert_eq!(read(&b), " 1:alice 2:bob|");
        // Leaving frees the seat, and so does ending the visit.
        a.keys.send("leave".into()).unwrap();
        assert_eq!(read(&a), " 2:bob|");
        drop(b);
        std::thread::sleep(Duration::from_millis(200));
        let d = r.visit(named("dora")).unwrap();
        assert_eq!(read(&d), "seat 1 1|");
        d.keys.send("x".into()).unwrap();
        assert_eq!(read(&d), " 1:dora|");
    }

    #[test]
    fn waiting_does_not_lift_the_limits() {
        // An animation within the budget runs.
        let (_t, r) = room(
            "anim",
            r#"
            fn main() {
                for i in 0..20 { print("*****"); wait(20); }
                print("done");
            }
            "#,
        );
        assert!(watch(&r).ends_with("done"));
        // Short waits do not turn into a flood or a busy loop.
        let (_t, r) = room(
            "flood-wait",
            r#"
            fn main() {
                let s = "x".pad(60000, "x");
                for i in 0..30 { print(s); wait(20); }
            }
            "#,
        );
        // 1.8 MB printed, the budget lets 1 MiB through plus a trickle.
        let n = watch(&r).len();
        assert!(n < 1024 * 1024 + 30 * 20 * BYTES_PER_MS + 60_000, "{n}");
        let (_t, r) = room(
            "busy-wait",
            r#"
            fn main() {
                loop { let n = 0; while n < 50000 { n += 1; } wait(20); }
            }
            "#,
        );
        assert!(watch(&r).contains("too much work"));
    }

    #[test]
    fn api_basics() {
        let (_t, r) = room(
            "basics",
            r#"
            fn main() {
                cls();
                color("bright_yellow", "blue");
                print("hi " + user().name + " from " + user().country + "\n");
                show("hello.ans");
                let k = key();
                print("[" + k + "]");
                let msg = input("> ", 5);
                append("book.txt", user().name + ": " + msg);
                set("visits", "1");
                print("|" + lines("book.txt", 10)[0] + "|" + get("visits") + "|");
                print(files(".").len());
                bye();
                print("never");
            }
            "#,
        );
        let out = play(&r, &["x", "c", "o", "o", "l", "!", "!", "backspace", "!", "enter"]);
        assert!(out.contains("\x1b[2J"), "{out:?}");
        assert!(out.contains("\x1b[0;93;44m"), "{out:?}");
        assert!(out.contains("hi alice from IT\r\n"), "{out:?}");
        assert!(out.contains("██ hello") && !out.contains("SAUCE"), "{out:?}");
        assert!(out.contains("[x]"), "{out:?}");
        assert!(out.contains("|alice: cool!|1|"), "{out:?}");
        assert!(!out.contains("never") && !out.contains("room stopped"), "{out:?}");
    }

    /// What the visitor sees after these keys, on the emulator of the client.
    fn screen_after(room: &Arc<Room>, keys: &[&str]) -> String {
        let mut parser = crate::term::emulator();
        parser.process(play(room, keys).as_bytes());
        let rows: Vec<String> =
            parser.screen().rows(0, crate::term::COLS).map(|r| r.trim_end().to_string()).collect();
        rows.join("\n")
    }

    #[test]
    fn a_line_can_be_edited_in_the_middle() {
        let (_t, r) = room(
            "edit",
            r#"fn main() { at(3, 4); let l = input("Title: ", 300); at(1, 20); print("[" + l + "]"); key(); }"#,
        );
        let edit = |text: &str, then: &[&str]| {
            let typed = keys(text);
            let all: Vec<&str> = typed.iter().map(String::as_str).chain(then.iter().copied()).collect();
            screen_after(&r, &all)
        };
        let s = edit(
            "helo",
            &["left", "l", "home", "delete", "H", "right", "X", "backspace", "end", "!", "enter"],
        );
        assert!(s.contains("  Title: Hello!\n") && s.contains("[Hello!]"), "{s}");
        // Past both ends nothing happens.
        let s = edit("ab", &["right", "delete", "home", "left", "backspace", "x", "enter"]);
        assert!(s.contains("  Title: xab\n") && s.contains("[xab]"), "{s}");
        // 71 characters fill the first row, the rest goes on the next one.
        let long = "a".repeat(71) + "bcd";
        let s = edit(&long, &["home", "Z", "enter"]);
        assert!(s.contains(&format!("  Title: Z{}\nabcd\n", "a".repeat(70))), "{s}");
        // Backspace goes back over the edge.
        let s = edit(&long, &["backspace", "backspace", "backspace", "backspace", "!", "enter"]);
        assert!(s.contains(&format!("  Title: {}!\n\n", "a".repeat(70))), "{s}");
        // Up and down move between the rows of a long line.
        let s = edit(&long, &["up", "X", "down", "Y", "enter"]);
        assert!(s.contains("[aaa") && s.contains("X") && s.contains("Y"), "{s}");
        // Characters two columns wide.
        let s = edit("日本", &["left", "x", "left", "backspace", "enter"]);
        assert!(s.contains("  Title: x本\n") && s.contains("[x本]"), "{s}");
    }

    #[test]
    fn a_line_can_be_edited_after_the_screen_scrolled() {
        let (_t, r) = room(
            "edit-scroll",
            r#"fn main() { at(1, 24); print("above\n"); let l = input("> ", 300); key(); }"#,
        );
        let typed = "a".repeat(200);
        let mut k = keys(&typed);
        k.extend(["home", "X", "end", "backspace", "Y"].map(String::from));
        let k: Vec<&str> = k.iter().map(String::as_str).collect();
        let s = screen_after(&r, &k);
        let want = format!("above\n> X{}\n{}\n{}Y", "a".repeat(77), "a".repeat(80), "a".repeat(42));
        assert_eq!(s.trim_start_matches('\n'), want, "{s}");
    }

    #[test]
    fn offering_files() {
        let (_t, r) = room("offer", r#"fn main() { print("got:" + offer("hello.ans")); offer("../x"); }"#);
        let out = play(&r, &[]);
        assert!(out.contains("[offer hello.ans]got:true"), "{out:?}");
        assert!(out.contains("not allowed"), "{out:?}");
    }

    #[test]
    fn endless_loop_is_stopped() {
        let (_t, r) = room("loop", "fn main() { loop { } }");
        assert!(watch(&r).contains("too much work"));
    }

    #[test]
    fn waiting_resets_the_budget() {
        // Each round does well under the limit, many rounds together exceed it.
        let (_t, r) = room(
            "budget",
            "fn main() { for i in 0..20 { let x = 0; for j in 0..20000 { x += 1; } key(); } print(\"done\"); }",
        );
        let keys: Vec<&str> = vec!["a"; 20];
        let out = play(&r, &keys);
        assert!(out.contains("done"), "{out:?}");
    }

    #[test]
    fn flooding_output_is_stopped() {
        let (_t, r) = room(
            "flood",
            r#"fn main() { let s = "x"; for i in 0..15 { s += s; } loop { cls(); print(s); } }"#,
        );
        assert!(watch(&r).contains("too much output"));
    }

    #[test]
    fn huge_strings_are_refused() {
        let (_t, r) = room("huge", r#"fn main() { let s = "x"; loop { s += s; key(); } }"#);
        let keys: Vec<&str> = vec!["a"; 40];
        assert!(play(&r, &keys).contains("room stopped"));
    }

    #[test]
    fn paths_cannot_leave_the_room() {
        for bad in [
            r#"show("../secret")"#,
            r#"show("/etc/passwd")"#,
            r#"append("../x", "y")"#,
            r#"lines("a/b", 1)"#,
            r#"files("..")"#,
        ] {
            let (_t, r) = room("paths", &format!("fn main() {{ {bad}; }}"));
            let out = play(&r, &[]);
            assert!(out.contains("not allowed") || out.contains("bad data file name"), "{bad}: {out:?}");
        }
    }

    #[test]
    fn no_eval_no_import() {
        let (_t, r) = room("eval", r#"fn main() { eval("1"); }"#);
        assert!(play(&r, &[]).contains("room stopped"));
        let (_t, r) = room("import", r#"import "/etc/passwd" as p; fn main() { }"#);
        assert!(play(&r, &[]).contains("room stopped"));
    }

    #[test]
    fn script_errors_are_shown_not_fatal() {
        let (_t, r) = room("err", "fn main() { let x = ; }");
        assert!(play(&r, &[]).contains("room stopped"));
    }

    #[test]
    fn visitor_leaving_ends_quietly() {
        let (_t, r) = room("leave", "fn main() { loop { key(); } }");
        assert!(!play(&r, &["a", "b"]).contains("room stopped"));
    }

    #[test]
    fn room_has_a_visitor_limit() {
        let (_t, r) = room("full", "fn main() { loop { key(); } }");
        let visits: Vec<_> = (0..MAX_VISITORS).map(|_| r.visit(who()).unwrap()).collect();
        assert!(r.visit(who()).is_err());
        drop(visits);
    }

    #[test]
    fn flood_control_lets_typing_and_pastes_through() {
        let t0 = Instant::now();
        let mut f = Flood::new(t0);
        // A paste: the whole burst passes at once.
        for _ in 0..KEY_BURST as usize {
            assert!(matches!(f.check("a", t0), KeyVerdict::Pass));
        }
        assert!(matches!(f.check("a", t0), KeyVerdict::Drop));
        // A second later the bucket holds KEY_RATE keys again.
        let t1 = t0 + Duration::from_secs(1);
        for _ in 0..KEY_RATE as usize {
            assert!(matches!(f.check("a", t1), KeyVerdict::Pass));
        }
        // Key names are short: a long one never reaches the script.
        let t2 = t1 + Duration::from_secs(60);
        assert!(matches!(f.check(&"x".repeat(MAX_KEY + 1), t2), KeyVerdict::Drop));
        assert!(matches!(f.check("enter", t2), KeyVerdict::Pass));
        // Whoever keeps flooding is sent away.
        let verdicts: Vec<_> = (0..FLOOD_DROPS).map(|_| f.drop_one()).collect();
        assert!(matches!(verdicts.last(), Some(KeyVerdict::Flooding)));
    }

    /// A copy of the test room in tests/room, so tests never write into
    /// the repository.
    pub fn test_room_copy(tag: &str) -> PathBuf {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/room");
        let dir = std::env::temp_dir().join(format!("antwire-testroom-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("pub")).unwrap();
        for f in ["main.rhai", "welcome.ans", "news.txt", "pub/hello.txt"] {
            std::fs::copy(src.join(f), dir.join(f)).unwrap();
        }
        dir
    }

    #[test]
    fn test_room_works() {
        let dir = test_room_copy("local");
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        let out = play(&r, &["3", "1", "x", "q"]);
        assert!(out.contains("Hello alice") && out.contains("See you soon"), "{out:?}");
        assert!(
            out.contains("[1] hello.txt") && out.contains("[offer hello.txt]") && out.contains("done"),
            "{out:?}"
        );
    }

    fn copy_dir(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for e in std::fs::read_dir(src).unwrap().flatten() {
            let (from, to) = (e.path(), dst.join(e.file_name()));
            if e.file_name() == "data" {
                continue;
            }
            if from.is_dir() { copy_dir(&from, &to) } else { std::fs::copy(&from, &to).map(|_| ()).unwrap() }
        }
    }

    fn keys(text: &str) -> Vec<String> {
        text.chars().map(|c| if c == '\n' { "enter".to_string() } else { c.to_string() }).collect()
    }

    #[test]
    fn guess_the_number_works() {
        let dir = std::env::temp_dir().join(format!("antwire-guess-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/guess"), &dir);
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        // Text first, then every number in turn: one of them is the secret.
        // The key after the right one answers "Play again?" with a digit.
        let mut typed = String::from(
            "abc
",
        );
        for n in 1..=100 {
            typed += &format!("{n}\n");
        }
        let k = keys(&typed);
        let k: Vec<&str> = k.iter().map(String::as_str).collect();
        let out = play(&r, &k);
        assert!(out.contains("GUESS") || out.contains("████"), "{out:?}");
        assert!(out.contains("A number from 1 to 100, please."), "{out:?}");
        assert!(out.contains("Right! It was") && out.contains("new record"), "{out:?}");
        assert!(out.contains("Thanks for playing") && !out.contains("room stopped"), "{out:?}");
        let kv = std::fs::read_to_string(dir.join("data/kv.ini")).unwrap();
        assert!(kv.contains("best") && kv.contains("alice"), "{kv}");
    }

    /// The three CEPT pages and the keys of the old keypads: a digit,
    /// *number#, # for the next page, Esc to hang up.
    #[test]
    fn videotel_works() {
        let dir = std::env::temp_dir().join(format!("antwire-videotel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/videotel"), &dir);
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        let out = play(&r, &["2", "*", "9", "#", "#", "*", "1", "#", "esc"]);
        // The index, the weather, the page that does not exist, the news,
        // the index again by *1#, then the end.
        assert!(out.contains("Scegli una pagina"), "{out:?}");
        assert!(out.contains("Previsioni") && out.contains("Cagliari"), "{out:?}");
        assert!(out.contains("PAGINA NON DISPONIBILE"), "{out:?}");
        assert!(out.contains("Pinguini") && out.contains("arrivato"), "{out:?}");
        assert_eq!(out.matches("Scegli una pagina").count(), 2, "{out:?}");
        assert!(out.contains("Collegamento terminato") && !out.contains("room stopped"), "{out:?}");
        // Mosaics are block sextants, accents come through and the page
        // sits in the middle of the screen.
        assert!(out.chars().any(|c| ('\u{1FB00}'..='\u{1FB3B}').contains(&c)), "{out:?}");
        assert!(out.contains("è arrivato") && out.contains("\x1b[24;21H"), "{out:?}");
    }

    #[test]
    fn rooms_read_and_make_dates() {
        let (_t, r) = room(
            "dates",
            r#"
            fn main() {
                let d = date(1797675123);
                print(`[${d.year}-${d.month}-${d.day} ${d.hour}:${d.minute}:${d.second} ${d.weekday}]`);
                print(`[${time(2026, 12, 19, 10, 12, 3)}] [${time(1970, 1, 1)}]`);
                print(`[${days_in_month(2028, 2)}] [${days_in_month(2026, 2)}]`);
                // Days to Christmas, counted at midnight UTC.
                let christmas = time(2026, 12, 25);
                print(`[${(christmas - time(2026, 12, 19)) / 86400}]`);
                time(2026, 2, 30);
            }
            "#,
        );
        let out = play(&r, &[]);
        assert!(out.contains("[2026-12-19 10:12:3 6]"), "{out:?}");
        assert!(out.contains("[1797675123] [0]"), "{out:?}");
        assert!(out.contains("[29] [28]") && out.contains("[6]"), "{out:?}");
        assert!(out.contains("has no day 30"), "{out:?}");
    }

    /// Every .rhai file of the folder is part of the room. Errors name the
    /// file they come from, a function written twice is refused.
    #[test]
    fn rooms_can_be_split_over_files() {
        let (t, r) = room("split", "fn main() { hello(user().name); print(`[${twice(21)}]`); }");
        std::fs::write(t.0.join("saluti.rhai"), "fn hello(name) { print(`[ciao ${name}]`); }").unwrap();
        std::fs::write(t.0.join("conti.rhai"), "fn twice(n) { n * 2 }").unwrap();
        // Links and subfolders are not part of it.
        std::fs::create_dir_all(t.0.join("sub")).unwrap();
        std::fs::write(t.0.join("sub/other.rhai"), "fn hello(name) { }").unwrap();
        let out = play(&r, &[]);
        assert!(out.contains("[ciao alice]") && out.contains("[42]"), "{out:?}");

        std::fs::write(t.0.join("conti.rhai"), "fn twice(n) { missing(n) }").unwrap();
        let out = play(&r, &[]);
        assert!(out.contains("conti.rhai: Function not found: missing"), "{out:?}");

        std::fs::write(t.0.join("conti.rhai"), "fn hello(name) { }").unwrap();
        let out = play(&r, &[]);
        assert!(out.contains("fn hello is written twice, in conti.rhai and in saluti.rhai"), "{out:?}");

        std::fs::write(t.0.join("conti.rhai"), "fn twice(n) {").unwrap();
        assert!(play(&r, &[]).contains("conti.rhai: "));
    }

    /// Whole numbers stay whole, a number with a point is a decimal and the
    /// math functions work on both.
    #[test]
    fn rooms_have_decimals_and_math() {
        let (_t, r) = room(
            "math",
            r#"
            fn main() {
                print(`[${7 / 2}] [${7.0 / 2}] [${7 % 2}]`);
                print(`[${sqrt(16.0)}] [${round(2.6)}] [${floor(-1.5)}] [${abs(-3)}]`);
                print(`[${(PI() * 100.0).to_int()}] [${parse_float("2.5") * 2}]`);
                print(`[${sin(0.0)}] [${to_float(3) / 4}] [${ceiling(1.2).to_int()}]`);
            }
            "#,
        );
        let out = play(&r, &[]);
        assert!(out.contains("[3] [3.5] [1]"), "{out:?}");
        assert!(out.contains("[4.0] [3.0] [-2.0] [3]"), "{out:?}");
        assert!(out.contains("[314] [5.0]"), "{out:?}");
        assert!(out.contains("[0.0] [0.75] [2]"), "{out:?}");
    }

    /// Blobs and bit fields are not part of the rooms.
    #[test]
    fn rooms_have_no_blobs_or_bit_fields() {
        let (_t, r) = room("blob", "fn main() { let b = blob(4); }");
        assert!(play(&r, &[]).contains("Function not found: blob"));
        let (_t, r) = room("bits", "fn main() { let x = 5; x.get_bit(0); }");
        assert!(play(&r, &[]).contains("Function not found: get_bit"));
    }

    #[test]
    fn random_stays_in_range() {
        let (_t, r) = room(
            "random",
            r#"
            fn main() {
                let ok = true;
                for i in 0..200 {
                    let n = random(3, 7);
                    if n < 3 || n > 7 { ok = false; }
                }
                print(`[${ok}] [${random(5, 5)}]`);
                random(2, 1);
            }
            "#,
        );
        let out = play(&r, &[]);
        assert!(out.contains("[true] [5]"), "{out:?}");
        assert!(out.contains("min is larger than max"), "{out:?}");
    }

    /// A long file never stops the script: `lines` gives the newest that
    /// fit and `since` the rest at the next call.
    #[test]
    fn long_files_are_read_in_parts() {
        let (t, r) = room(
            "longfiles",
            r#"
            fn main() {
                let l = lines("long.txt", 1000);
                print(`[${l.len() < 1000} ${l[l.len() - 1]}]`);
                let pos = 0;
                let n = 0;
                loop {
                    let got = since("long.txt", pos);
                    if got.lines.len() == 0 { break; }
                    n += got.lines.len();
                    pos = got.next;
                }
                print(`[${n} in all]`);
            }
            "#,
        );
        std::fs::create_dir_all(t.0.join("data")).unwrap();
        let text: String = (1..=1000).map(|i| format!("{} {i}\n", "x".repeat(200))).collect();
        std::fs::write(t.0.join("data/long.txt"), text).unwrap();
        let out = play(&r, &[]);
        assert!(out.contains("[true x") && out.contains("x 1000]") && out.contains("[1000 in all]"), "{out}");
    }

    #[test]
    fn winter_wonderlands_works() {
        let dir = std::env::temp_dir().join(format!("antwire-winter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/winter"), &dir);
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        r.set_sysop("carol");
        // A topic with a reply, a download, a message for the absent sysop.
        let k = keys("mnSnow storm\nDeep and cold\nrYes indeed\nqqt2dxqqpHello carol\nxg");
        let k: Vec<&str> = k.iter().map(String::as_str).collect();
        let out = play(&r, &k);
        assert!(out.contains("Message base") && out.contains("NO CARRIER"), "{out:?}");
        assert!(out.contains("[offer how-to-use-antwire-en.txt]"), "{out:?}");
        assert!(out.contains("carol is away"), "{out:?}");
        let data = dir.join("data");
        let topics = std::fs::read_to_string(data.join("topics.txt")).unwrap();
        assert!(topics.trim_end().ends_with("|alice 1234|Snow storm"), "{topics}");
        let id = topics.split('|').next().unwrap();
        let posts = std::fs::read_to_string(data.join(format!("p-{id}.txt"))).unwrap();
        assert!(
            posts.contains("|alice 1234|Deep and cold") && posts.contains("|alice 1234|Yes indeed"),
            "{posts}"
        );
        let mail = std::fs::read_to_string(data.join("sysop-mail.txt")).unwrap();
        assert!(mail.trim_end().ends_with("|Hello carol"), "{mail}");
        // alice paged a moment ago: the limit keeps the next page in the
        // mailbox even with the sysop back.
        let (to, pages) = std::sync::mpsc::channel();
        r.on_page(to);
        r.set_sysop_here(true);
        let k = keys("pAgain\nxg");
        let k: Vec<&str> = k.iter().map(String::as_str).collect();
        let out = play(&r, &k);
        assert!(out.contains("carol is at the keyboard") && out.contains("waits in the mailbox"), "{out:?}");
        // Another visitor reaches carol at the interface.
        let bob = Visitor { name: "bob".into(), fingerprint: "5678".into(), country: "DE".into() };
        let k = keys("pHi carol\nxg");
        let k: Vec<&str> = k.iter().map(String::as_str).collect();
        let out = play_as(&r, bob, &k);
        assert!(out.contains("[page Hi carol]") && out.contains("The sysop got your page"), "{out:?}");
        drop(pages);
    }

    /// Winter Wonderlands with the moderation on: alice is the sysop.
    fn moderated_winter(tag: &str) -> (Arc<Room>, TestRoom) {
        let dir = std::env::temp_dir().join(format!("antwire-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/winter"), &dir);
        let script = std::fs::read_to_string(dir.join("moderation.rhai")).unwrap();
        let on = script.replace("fn moderated() {\n    false\n}", "fn moderated() {\n    true\n}");
        assert_ne!(script, on, "the moderation is off by default");
        std::fs::write(dir.join("moderation.rhai"), on).unwrap();
        std::fs::write(dir.join("sysops.txt"), "The sysop:\n12 34\n").unwrap();
        (Room::open(&dir).unwrap(), TestRoom(dir))
    }

    /// A new author waits for the sysop, writes freely once approved and
    /// disappears with every message when hidden.
    #[test]
    fn winter_moderation() {
        let (r, t) = moderated_winter("moderation");
        let visit = |name: &str, fp: &str, typed: &str| {
            let who = Visitor { name: name.into(), fingerprint: fp.into(), country: "DE".into() };
            let k = keys(typed);
            let out = play_as(&r, who, &k.iter().map(String::as_str).collect::<Vec<_>>());
            assert!(!out.contains("room stopped") || out.contains("visitor left"), "{out}");
            out
        };
        let topics = || std::fs::read_to_string(t.0.join("data/topics.txt")).unwrap_or_default();

        // bob leaves one message, not two. It names another author in vain.
        let out = visit("bob", "56 78", "mnCold | hello\nMy first 9999| lines\nxnxqg");
        assert!(out.contains("appears when the sysop approves you"), "{out}");
        assert!(out.contains("One at a time"), "{out}");
        assert_eq!(topics(), "", "nothing is published before the sysop says so");
        assert!(!visit("carol", "9999", "mqg").contains("Cold"));
        assert!(visit("bob", "5678", "cxg").contains("APPROVED CALLERS ONLY"));
        // Only the sysop approves.
        assert!(!visit("carol", "9999", "aqg").contains("New authors"));
        let out = visit("carol", "9999", "mnWarm\nJunk\nxqg");
        assert!(out.contains("appears when"), "{out}");
        let out = visit("alice", "1234", "aarg");
        assert!(out.contains("pprove 2") && out.contains("My first 9999| lines"), "{out}");
        assert!(
            topics().ends_with("|bob 5678|Cold / hello\n") && topics().lines().count() == 1,
            "{}",
            topics()
        );

        // Approved, bob writes at once. Refused, carol cannot.
        let out = visit("bob", "5678", "m1rA second one\nqqg");
        assert!(out.contains("My first 9999| lines") && out.contains("A second one"), "{out}");
        assert!(visit("bob", "5678", "c/q\ng").contains("YOU ARE NUMBER 1"));
        assert!(visit("carol", "9999", "mnxqg").contains("does not take messages from you"));

        // Hidden, everything of bob goes. Shown again, it is back.
        assert!(visit("alice", "1234", "m1xbob\nxqqg").contains("Hidden, here"));
        assert!(visit("dave", "7777", "mqg").contains("No topics yet"));
        assert!(visit("bob", "5678", "mnxqg").contains("does not take messages from you"));

        // Twenty can wait, the next one finds no place.
        for i in 0..20 {
            assert!(visit("bot", &format!("a{i:03}"), "mnSpam\nspam\nxqg").contains("appears when"));
        }
        assert!(visit("bot", "b000", "mnxqg").contains("Too many new authors"));
        assert_eq!(topics().lines().count(), 1);
        assert!(visit("alice", "1234", &format!("a{}g", "r".repeat(20))).contains("pprove 20"));
        assert!(visit("bot", "b000", "mnSpam\nspam\nxqg").contains("appears when"));
    }

    /// The longest texts fit where they wait, and a full message base is
    /// drawn within the work a visit may do.
    #[test]
    fn winter_moderation_fits_its_limits() {
        let (r, t) = moderated_winter("fullbase");
        let bob = || Visitor { name: "bob@56780".into(), fingerprint: "5".repeat(32), country: "DE".into() };
        let k = keys(&format!("mn{}\n{}\nxqg", "\u{1f41c}".repeat(60), "\u{1f41c}".repeat(160)));
        let out = play_as(&r, bob(), &k.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(out.contains("appears when") && !out.contains("too long"), "{out}");

        let data = t.0.join("data");
        let id = |i: usize| format!("{i:032x}");
        let kv: String = (0..900)
            .map(|i| format!("author-{} = {}\n", id(i), if i % 2 == 0 { "ok" } else { "no" }))
            .collect();
        std::fs::write(data.join("kv.ini"), kv).unwrap();
        let topics: String =
            (0..1000).map(|i| format!("{i}|1766000000|ant@12345 {}|Topic\n", id(i))).collect();
        std::fs::write(data.join("topics.txt"), topics).unwrap();
        let posts: String =
            (0..1000).map(|i| format!("1766000000|ant@12345 {}|{}\n", id(i), "word ".repeat(16))).collect();
        for i in 980..1000 {
            std::fs::write(data.join(format!("p-{i}.txt")), &posts).unwrap();
        }
        let start = Instant::now();
        let k = keys("m1qqg");
        let out = play_as(&r, bob(), &k.iter().map(String::as_str).collect::<Vec<_>>());
        eprintln!("full message base: {:?}", start.elapsed());
        assert!(
            out.contains(" posts · started")
                && out.contains("line 1 of")
                && out.contains("NO CARRIER")
                && !out.contains("room stopped"),
            "{}",
            &out[out.len().saturating_sub(600)..]
        );
    }

    /// The snow of Winter Wonderlands runs for as long as the visitor
    /// watches: each step costs less work than its wait gives back.
    #[test]
    fn winter_snow_fits_its_budget() {
        let dir = std::env::temp_dir().join(format!("antwire-snow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/winter"), &dir);
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        let v = r.visit(who()).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            let _ = v.output.recv_timeout(Duration::from_millis(50));
        }
        let step = r.step_ops.load(Ordering::Relaxed);
        eprintln!("snow step: {step} operations, {} given back", 120 * OPS_PER_MS);
        assert!(step > 1000, "the snow did not run: {step}");
        assert!(step * 3 / 2 < 120 * OPS_PER_MS, "a step costs {step}, the wait gives {}", 120 * OPS_PER_MS);
    }

    #[test]
    fn winter_chat_line() {
        let dir = std::env::temp_dir().join(format!("antwire-line-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/winter"), &dir);
        let _t = TestRoom(dir.clone());
        let r = Room::open(&dir).unwrap();
        let named = |n: &str| Visitor { name: n.into(), ..who() };
        let send = |v: &Visit, text: &str| {
            for k in keys(text) {
                v.keys.send(k).unwrap();
            }
        };
        // Collects output until `want` shows up or 8 seconds pass.
        let until = |v: &Visit, want: &str| {
            let mut out = Vec::new();
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end && !String::from_utf8_lossy(&out).contains(want) {
                if let Ok(Out::Bytes(b)) = v.output.recv_timeout(Duration::from_millis(200)) {
                    out.extend(b);
                }
            }
            String::from_utf8_lossy(&out).into_owned()
        };
        let a = r.visit(named("alice")).unwrap();
        send(&a, "c");
        assert!(until(&a, "YOU ARE NUMBER 1").contains("YOU ARE NUMBER 1"));
        let b = r.visit(named("bob")).unwrap();
        send(&b, "c");
        let shown = until(&b, "02*  bob");
        assert!(shown.contains("01   alice") && shown.contains("02*  bob"), "{shown}");
        // bob writes to number 1. alice is not typing: the queue comes in.
        send(&b, "1 hello from the cold\n");
        let got = until(&a, "bob: hello from the cold");
        assert!(got.contains("(02) bob: hello from the cold"), "{got}");
        // A banner reaches everybody.
        send(&a, "/banner the fire is lit\n");
        let got = until(&b, "BANNER FROM alice");
        assert!(got.contains("*** BANNER FROM alice: the fire is lit ***"), "{got}");
        // Numbers that nobody has, and hanging up.
        send(&b, "7 anyone?\n");
        assert!(until(&b, "NUMBER 7 IS NOT CONNECTED").contains("NUMBER 7 IS NOT CONNECTED"));
        send(&b, "/q\n");
        assert!(until(&b, "CLR CONF").contains("CLR CONF"));
        let log = std::fs::read_to_string(dir.join("data/line.log")).unwrap();
        assert!(
            log.contains("|bob|alice|hello from the cold") && log.contains("|alice|*|the fire is lit"),
            "{log}"
        );
    }
}

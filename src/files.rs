//! File transfers in the spirit of ZMODEM (SPEC.md 5): batches, resume
//! after a broken connection, a checksum over the whole file and a final
//! confirmation from the receiver.

use crate::proto::{MAX_CHUNK, Msg, Tx};
use anyhow::{Context, Result, anyhow, bail};
use pheromone::clean;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const MAX_INCOMING: usize = 8;

/// What the interface is told about.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The other side offers a file: answer with accept or reject.
    Offered {
        id: u32,
        name: String,
        size: u64,
    },
    Progress {
        name: String,
        sending: bool,
        done: u64,
        total: u64,
        bps: u64,
    },
    /// Resuming a transfer that broke earlier.
    Resumed {
        name: String,
        sending: bool,
        from: u64,
    },
    Received {
        name: String,
        path: PathBuf,
        size: u64,
        secs: u64,
    },
    /// The receiver checked and saved the file.
    Sent {
        name: String,
        size: u64,
        secs: u64,
    },
    Rejected {
        name: String,
    },
    Failed {
        name: String,
        reason: String,
    },
}

struct Outgoing {
    path: PathBuf,
    name: String,
    size: u64,
    started: Instant,
    cancel: Arc<AtomicBool>,
    done: Option<mpsc::Sender<bool>>,
}

struct Offered {
    name: String,
    size: u64,
    sha256: [u8; 32],
}

struct Incoming {
    name: String,
    size: u64,
    sha256: [u8; 32],
    part: PathBuf,
    file: File,
    hasher: Sha256,
    have: u64,
    started: Instant,
    last_event: Instant,
}

/// The transfers of one session, in both directions.
pub struct Transfers {
    tx: Tx,
    downloads: PathBuf,
    next_id: AtomicU32,
    outgoing: Mutex<HashMap<u32, Outgoing>>,
    offered: Mutex<HashMap<u32, Offered>>,
    incoming: Mutex<HashMap<u32, Incoming>>,
    events: Box<dyn Fn(Event) + Send + Sync>,
}

impl Transfers {
    pub fn new(tx: Tx, downloads: PathBuf, events: impl Fn(Event) + Send + Sync + 'static) -> Arc<Transfers> {
        Arc::new(Transfers {
            tx,
            downloads,
            next_id: AtomicU32::new(1),
            outgoing: Mutex::new(HashMap::new()),
            offered: Mutex::new(HashMap::new()),
            incoming: Mutex::new(HashMap::new()),
            events: Box::new(events),
        })
    }

    fn send(&self, m: &Msg) -> Result<()> {
        self.tx.send(m)
    }

    /// Offers a file. `done` learns whether it arrived.
    pub fn offer(&self, path: &Path, done: Option<mpsc::Sender<bool>>) -> Result<u32> {
        let meta = std::fs::metadata(path).with_context(|| format!("{}", path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a file", path.display());
        }
        let name = safe_name(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let sha256 = hash_file(path, None)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.outgoing.lock().unwrap().insert(
            id,
            Outgoing {
                path: path.to_path_buf(),
                name: name.clone(),
                size: meta.len(),
                started: Instant::now(),
                cancel: Arc::new(AtomicBool::new(false)),
                done,
            },
        );
        self.send(&Msg::FileOffer { id, name, size: meta.len(), sha256 })?;
        Ok(id)
    }

    /// Accepts an offer. A `.part` file left by an earlier attempt is resumed.
    pub fn accept(&self, id: u32) -> Result<()> {
        let Some(o) = self.offered.lock().unwrap().remove(&id) else { bail!("no such offer") };
        if self.incoming.lock().unwrap().len() >= MAX_INCOMING {
            bail!("too many files at once");
        }
        std::fs::create_dir_all(&self.downloads)
            .with_context(|| format!("creating {}", self.downloads.display()))?;
        let part = self.downloads.join(format!("{}.part", o.name));
        let mut file = OpenOptions::new().create(true).read(true).append(true).open(&part)?;
        let mut hasher = Sha256::new();
        let mut have = 0;
        let mut buf = vec![0u8; 64 * 1024];
        file.seek(SeekFrom::Start(0))?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            have += n as u64;
        }
        let prefix = if have > 0 { hasher.clone().finalize().into() } else { [0u8; 32] };
        let now = Instant::now();
        self.incoming.lock().unwrap().insert(
            id,
            Incoming {
                name: o.name,
                size: o.size,
                sha256: o.sha256,
                part,
                file,
                hasher,
                have,
                started: now,
                last_event: now,
            },
        );
        self.send(&Msg::FileAccept { id, offset: have, prefix })
    }

    pub fn reject(&self, id: u32) -> Result<()> {
        self.offered.lock().unwrap().remove(&id);
        self.send(&Msg::FileReject { id })
    }

    /// Offers waiting for an answer: (id, name, size).
    pub fn pending(&self) -> Vec<(u32, String, u64)> {
        let mut v: Vec<_> =
            self.offered.lock().unwrap().iter().map(|(id, o)| (*id, o.name.clone(), o.size)).collect();
        v.sort();
        v
    }

    /// Stops every transfer in both directions. `.part` files stay for a resume.
    pub fn cancel_all(&self) {
        let out: Vec<u32> = self.outgoing.lock().unwrap().keys().copied().collect();
        for id in out {
            self.fail_outgoing(id, "cancelled", true);
        }
        let inc: Vec<u32> = self.incoming.lock().unwrap().keys().copied().collect();
        for id in inc {
            self.fail_incoming(id, "cancelled", true);
        }
    }

    fn fail_outgoing(&self, id: u32, reason: &str, tell: bool) {
        if let Some(o) = self.outgoing.lock().unwrap().remove(&id) {
            o.cancel.store(true, Ordering::Relaxed);
            if let Some(d) = o.done {
                let _ = d.send(false);
            }
            if tell {
                let _ = self.send(&Msg::FileCancel { id, reason: reason.into() });
            }
            (self.events)(Event::Failed { name: o.name, reason: reason.into() });
        }
    }

    fn fail_incoming(&self, id: u32, reason: &str, tell: bool) {
        if let Some(i) = self.incoming.lock().unwrap().remove(&id) {
            if tell {
                let _ = self.send(&Msg::FileCancel { id, reason: reason.into() });
            }
            (self.events)(Event::Failed { name: i.name, reason: reason.into() });
        }
    }

    /// Handles a file message. Returns false for any other message.
    pub fn handle(self: &Arc<Self>, msg: &Msg) -> bool {
        match msg {
            Msg::FileOffer { id, name, size, sha256 } => {
                let name = safe_name(name);
                self.offered
                    .lock()
                    .unwrap()
                    .insert(*id, Offered { name: name.clone(), size: *size, sha256: *sha256 });
                (self.events)(Event::Offered { id: *id, name, size: *size });
            }
            Msg::FileReject { id } => {
                if let Some(o) = self.outgoing.lock().unwrap().remove(id) {
                    if let Some(d) = o.done {
                        let _ = d.send(false);
                    }
                    (self.events)(Event::Rejected { name: o.name });
                }
            }
            Msg::FileAccept { id, offset, prefix } => {
                let (id, offset, prefix) = (*id, *offset, *prefix);
                let me = Arc::clone(self);
                std::thread::spawn(move || {
                    if let Err(e) = me.send_data(id, offset, prefix) {
                        me.fail_outgoing(id, &format!("{e:#}"), true);
                    }
                });
            }
            Msg::FileFrom { id, offset } => {
                if let Err(e) = self.restart_at(*id, *offset) {
                    self.fail_incoming(*id, &format!("{e:#}"), true);
                }
            }
            Msg::FileData { id, data } => {
                if let Err(e) = self.write_data(*id, data) {
                    self.fail_incoming(*id, &format!("{e:#}"), true);
                }
            }
            Msg::FileEnd { id } => {
                // From the sender: data complete. From the receiver: confirmed.
                if self.incoming.lock().unwrap().contains_key(id) {
                    if let Err(e) = self.finish(*id) {
                        self.fail_incoming(*id, &format!("{e:#}"), true);
                    }
                } else if let Some(o) = self.outgoing.lock().unwrap().remove(id) {
                    if let Some(d) = o.done {
                        let _ = d.send(true);
                    }
                    (self.events)(Event::Sent {
                        name: o.name,
                        size: o.size,
                        secs: o.started.elapsed().as_secs(),
                    });
                }
            }
            Msg::FileCancel { id, reason } => {
                let reason = format!("the other side stopped: {}", clean(reason));
                self.fail_outgoing(*id, &reason, false);
                self.fail_incoming(*id, &reason, false);
                self.offered.lock().unwrap().remove(id);
            }
            _ => return false,
        }
        true
    }

    /// Sender: checks the receiver's prefix, then streams the rest.
    fn send_data(&self, id: u32, offset: u64, prefix: [u8; 32]) -> Result<()> {
        let (path, name, size, cancel) = {
            let mut out = self.outgoing.lock().unwrap();
            let o = out.get_mut(&id).ok_or_else(|| anyhow!("unknown transfer"))?;
            // Time the transfer, not the wait for an answer.
            o.started = Instant::now();
            (o.path.clone(), o.name.clone(), o.size, Arc::clone(&o.cancel))
        };
        let start = if offset > 0 && offset <= size && hash_file(&path, Some(offset))? == prefix {
            offset
        } else {
            0
        };
        self.send(&Msg::FileFrom { id, offset: start })?;
        if start > 0 {
            (self.events)(Event::Resumed { name: name.clone(), sending: true, from: start });
        }
        let mut f = File::open(&path)?;
        f.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0u8; MAX_CHUNK];
        let (t0, mut sent, mut last) = (Instant::now(), start, Instant::now());
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            self.send(&Msg::FileData { id, data: buf[..n].to_vec() })?;
            sent += n as u64;
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                let bps = rate(sent - start, t0);
                (self.events)(Event::Progress {
                    name: name.clone(),
                    sending: true,
                    done: sent,
                    total: size,
                    bps,
                });
            }
        }
        if sent != size {
            bail!("the file changed while sending");
        }
        (self.events)(Event::Progress {
            name,
            sending: true,
            done: sent,
            total: size,
            bps: rate(sent - start, t0),
        });
        self.send(&Msg::FileEnd { id })
    }

    /// Receiver: the sender's starting point. 0 means start over.
    fn restart_at(&self, id: u32, offset: u64) -> Result<()> {
        let mut inc = self.incoming.lock().unwrap();
        let Some(i) = inc.get_mut(&id) else { return Ok(()) };
        if offset == 0 && i.have > 0 {
            i.file.set_len(0)?;
            i.hasher = Sha256::new();
            i.have = 0;
        } else if offset != i.have {
            bail!("sender resumed at the wrong place");
        } else if offset > 0 {
            (self.events)(Event::Resumed { name: i.name.clone(), sending: false, from: offset });
        }
        i.started = Instant::now();
        Ok(())
    }

    fn write_data(&self, id: u32, data: &[u8]) -> Result<()> {
        let mut inc = self.incoming.lock().unwrap();
        let Some(i) = inc.get_mut(&id) else { return Ok(()) };
        if i.have + data.len() as u64 > i.size {
            bail!("more data than announced");
        }
        i.file.write_all(data)?;
        i.hasher.update(data);
        i.have += data.len() as u64;
        if i.last_event.elapsed() >= PROGRESS_EVERY {
            i.last_event = Instant::now();
            let bps = rate(i.have, i.started);
            (self.events)(Event::Progress {
                name: i.name.clone(),
                sending: false,
                done: i.have,
                total: i.size,
                bps,
            });
        }
        Ok(())
    }

    /// Receiver: checks size and SHA-256, moves the file in place, confirms.
    fn finish(&self, id: u32) -> Result<()> {
        let i = self.incoming.lock().unwrap().remove(&id).ok_or_else(|| anyhow!("unknown transfer"))?;
        if i.have != i.size {
            bail!("file incomplete");
        }
        let got: [u8; 32] = i.hasher.finalize().into();
        if got != i.sha256 {
            let _ = std::fs::remove_file(&i.part);
            bail!("checksum mismatch, the partial file was removed");
        }
        i.file.sync_all()?;
        drop(i.file);
        let path = unique(&self.downloads, &i.name);
        std::fs::rename(&i.part, &path)?;
        self.send(&Msg::FileEnd { id })?;
        (self.events)(Event::Received {
            name: i.name,
            path,
            size: i.size,
            secs: i.started.elapsed().as_secs(),
        });
        Ok(())
    }
}

fn rate(bytes: u64, since: Instant) -> u64 {
    let secs = since.elapsed().as_secs_f64().max(0.001);
    (bytes as f64 / secs) as u64
}

/// SHA-256 of the whole file, or of its first `limit` bytes.
fn hash_file(path: &Path, limit: Option<u64>) -> Result<[u8; 32]> {
    let f = File::open(path)?;
    let mut r: Box<dyn Read> = match limit {
        Some(n) => Box::new(f.take(n)),
        None => Box::new(f),
    };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().into())
}

/// A file name that is safe on every system: last path part only, no
/// control characters, no names Windows reserves.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = last
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect::<String>()
        .trim_matches([' ', '.'])
        .chars()
        .take(100)
        .collect();
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.insert(0, '_');
    }
    if s.is_empty() { "file".into() } else { s }
}

/// `name`, or `name (1)`, `name (2)`... when taken.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (1..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).expect("some name is free")
}

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// A status line in the style of `sz` and `rz`.
pub fn progress_line(name: &str, sending: bool, done: u64, total: u64, bps: u64) -> String {
    let eta = total.saturating_sub(done).checked_div(bps).unwrap_or(0);
    let pct = (done * 100).checked_div(total).unwrap_or(100);
    let filled = (pct / 5) as usize;
    format!(
        "{} {name}  [{}{}] {pct:>3}%  Bytes {}: {done}/{total}  BPS: {bps}  ETA {:02}:{:02}",
        if sending { "Sending:" } else { "Receiving:" },
        "#".repeat(filled),
        ".".repeat(20 - filled),
        if sending { "Sent" } else { "Received" },
        eta / 60,
        eta % 60
    )
}

// ---------------------------------------------------------------- drag and drop

/// Terminals paste the path of a dropped file: quoted, with backslash
/// escapes or as `file://` URIs. Returns the files when the whole line is
/// made of existing files, so a dropped file can be sent at once.
pub fn dropped_files(line: &str) -> Option<Vec<PathBuf>> {
    let line = line.trim();
    let files = |tokens: Vec<String>| -> Option<Vec<PathBuf>> {
        if tokens.is_empty() {
            return None;
        }
        let paths: Vec<PathBuf> = tokens.iter().map(|t| from_uri(t)).collect();
        paths.iter().all(|p| p.is_file()).then_some(paths)
    };
    files(split_words(line, cfg!(windows))).or_else(|| files(vec![line.to_string()]))
}

/// Paths typed after `/send`, with the same quoting rules as dropped files.
pub fn typed_paths(line: &str) -> Vec<PathBuf> {
    split_words(line, cfg!(windows)).iter().map(|t| from_uri(t)).collect()
}

/// Splits like a shell: quotes group words, a backslash escapes the next
/// character (not on Windows, where it separates folders).
fn split_words(line: &str, windows: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', q) if !windows && q != Some('\'') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    started = true;
                }
            }
            ('\'' | '"', None) => {
                quote = Some(c);
                started = true;
            }
            (c, Some(q)) if c == q => quote = None,
            (c, None) if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (c, _) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

fn from_uri(s: &str) -> PathBuf {
    let Some(rest) = s.strip_prefix("file://") else { return PathBuf::from(s) };
    // Skip an optional host: file://host/path.
    let path = match rest.find('/') {
        Some(i) => &rest[i..],
        None => rest,
    };
    let mut bytes = Vec::new();
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&path[i + 1..i + 3], 16)
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&bytes).into_owned();
    // file:///C:/x on Windows.
    let decoded = if cfg!(windows) && decoded.len() > 2 && decoded.as_bytes()[2] == b':' {
        decoded[1..].to_string()
    } else {
        decoded
    };
    PathBuf::from(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("antwire-files-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Two connected Transfers with their event logs.
    struct Pair {
        a: Arc<Transfers>,
        b: Arc<Transfers>,
        a_events: mpsc::Receiver<Event>,
        b_events: mpsc::Receiver<Event>,
    }

    fn pair(a_dir: &Path, b_dir: &Path) -> Pair {
        let (ca, cb) = pheromone::testing::pair();
        let mk = |c: pheromone::Session, dir: &Path| {
            let c = crate::proto::Session::of(c);
            let (etx, erx) = mpsc::channel();
            let etx = Mutex::new(etx);
            let t = Transfers::new(c.tx, dir.to_path_buf(), move |e| {
                let _ = etx.lock().unwrap().send(e);
            });
            let t2 = Arc::clone(&t);
            let mut rx = c.rx;
            std::thread::spawn(move || {
                while let Ok(m) = rx.recv() {
                    t2.handle(&m);
                }
            });
            (t, erx)
        };
        let (a, a_events) = mk(ca, a_dir);
        let (b, b_events) = mk(cb, b_dir);
        Pair { a, b, a_events, b_events }
    }

    fn wait_for(rx: &mpsc::Receiver<Event>, f: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let e =
                rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| panic!("timeout, saw {seen:?}"));
            let hit = f(&e);
            seen.push(e);
            if hit {
                return seen;
            }
        }
    }

    fn content(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    fn offered_id(rx: &mpsc::Receiver<Event>) -> u32 {
        match wait_for(rx, |e| matches!(e, Event::Offered { .. })).pop().unwrap() {
            Event::Offered { id, .. } => id,
            _ => unreachable!(),
        }
    }

    #[test]
    fn send_receive_and_confirm() {
        let (src, dst) = (tmp("src1"), tmp("dst1"));
        let data = content(300_000, 1);
        std::fs::write(src.join("photo.jpg"), &data).unwrap();
        let p = pair(&src, &dst);
        let (done_tx, done_rx) = mpsc::channel();
        p.a.offer(&src.join("photo.jpg"), Some(done_tx)).unwrap();
        let id = offered_id(&p.b_events);
        p.b.accept(id).unwrap();
        wait_for(&p.b_events, |e| matches!(e, Event::Received { .. }));
        wait_for(&p.a_events, |e| matches!(e, Event::Sent { .. }));
        assert!(done_rx.recv().unwrap());
        assert_eq!(std::fs::read(dst.join("photo.jpg")).unwrap(), data);
        assert!(!dst.join("photo.jpg.part").exists());

        // A second copy does not overwrite the first.
        p.a.offer(&src.join("photo.jpg"), None).unwrap();
        let id = offered_id(&p.b_events);
        p.b.accept(id).unwrap();
        wait_for(&p.b_events, |e| matches!(e, Event::Received { .. }));
        assert!(dst.join("photo (1).jpg").exists());
    }

    #[test]
    fn resumes_a_broken_transfer() {
        let (src, dst) = (tmp("src2"), tmp("dst2"));
        let data = content(200_000, 2);
        std::fs::write(src.join("big.bin"), &data).unwrap();
        std::fs::write(dst.join("big.bin.part"), &data[..120_000]).unwrap();
        let p = pair(&src, &dst);
        p.a.offer(&src.join("big.bin"), None).unwrap();
        let id = offered_id(&p.b_events);
        p.b.accept(id).unwrap();
        let seen = wait_for(&p.b_events, |e| matches!(e, Event::Received { .. }));
        assert!(seen.iter().any(|e| matches!(e, Event::Resumed { from: 120_000, .. })), "{seen:?}");
        assert_eq!(std::fs::read(dst.join("big.bin")).unwrap(), data);
    }

    #[test]
    fn a_foreign_part_file_starts_over() {
        let (src, dst) = (tmp("src3"), tmp("dst3"));
        let data = content(100_000, 3);
        std::fs::write(src.join("doc.pdf"), &data).unwrap();
        std::fs::write(dst.join("doc.pdf.part"), content(50_000, 99)).unwrap();
        let p = pair(&src, &dst);
        p.a.offer(&src.join("doc.pdf"), None).unwrap();
        let id = offered_id(&p.b_events);
        p.b.accept(id).unwrap();
        let seen = wait_for(&p.b_events, |e| matches!(e, Event::Received { .. }));
        assert!(!seen.iter().any(|e| matches!(e, Event::Resumed { .. })), "{seen:?}");
        assert_eq!(std::fs::read(dst.join("doc.pdf")).unwrap(), data);
    }

    #[test]
    fn reject_and_batch() {
        let (src, dst) = (tmp("src4"), tmp("dst4"));
        for (n, f) in ["a.txt", "b.txt", "c.txt"].iter().enumerate() {
            std::fs::write(src.join(f), content(1000 + n, n as u8)).unwrap();
        }
        let p = pair(&src, &dst);
        let (done_tx, done_rx) = mpsc::channel();
        p.a.offer(&src.join("a.txt"), Some(done_tx)).unwrap();
        p.a.offer(&src.join("b.txt"), None).unwrap();
        p.a.offer(&src.join("c.txt"), None).unwrap();
        for _ in 0..3 {
            offered_id(&p.b_events);
        }
        let pending = p.b.pending();
        assert_eq!(pending.len(), 3);
        p.b.reject(pending[0].0).unwrap();
        assert!(!done_rx.recv().unwrap());
        wait_for(&p.a_events, |e| matches!(e, Event::Rejected { .. }));
        p.b.accept(pending[1].0).unwrap();
        p.b.accept(pending[2].0).unwrap();
        wait_for(&p.b_events, |e| matches!(e, Event::Received { .. }));
        wait_for(&p.b_events, |e| matches!(e, Event::Received { .. }));
        assert!(!dst.join("a.txt").exists() && dst.join("b.txt").exists() && dst.join("c.txt").exists());
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(safe_name("a\x1b[31mb.txt"), "a_[31mb.txt");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name("NUL.txt"), "_NUL.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("what?.txt"), "what_.txt");
        assert_eq!(safe_name("photo.jpg"), "photo.jpg");
    }

    #[test]
    fn dropped_paths_are_recognised() {
        let d = tmp("drop");
        let a = d.join("my photo.jpg");
        let b = d.join("notes(1).txt");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"y").unwrap();
        let (sa, sb) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        // GNOME style: single quotes, several files.
        assert_eq!(dropped_files(&format!("'{sa}' '{sb}' ")), Some(vec![a.clone(), b.clone()]));
        // Windows Terminal style: double quotes.
        assert_eq!(dropped_files(&format!("\"{sa}\"")), Some(vec![a.clone()]));
        // macOS Terminal style: backslash escapes.
        if !cfg!(windows) {
            let escaped = sa.replace(' ', "\\ ");
            assert_eq!(dropped_files(&escaped), Some(vec![a.clone()]));
            let esc_b = sb.replace('(', "\\(").replace(')', "\\)");
            assert_eq!(dropped_files(&esc_b), Some(vec![b.clone()]));
        }
        // URIs, percent encoded.
        let uri = format!("file://{}", sa.replace(' ', "%20"));
        assert_eq!(dropped_files(&uri), Some(vec![a.clone()]));
        // Konsole style: the bare path with its space.
        assert_eq!(dropped_files(&sa), Some(vec![a.clone()]));
        // Ordinary chat is not a file.
        assert_eq!(dropped_files("hello, how are you?"), None);
        assert_eq!(dropped_files("/send"), None);
        assert_eq!(dropped_files(&format!("'{sa}' /missing/file")), None);
        assert_eq!(dropped_files(&d.to_string_lossy()), None, "folders are not sent");
    }

    #[test]
    fn progress_looks_like_zmodem() {
        let l = progress_line("a.zip", false, 512, 1024, 256);
        assert!(l.starts_with("Receiving: a.zip"), "{l}");
        assert!(
            l.contains("Bytes Received: 512/1024") && l.contains("BPS: 256") && l.contains("ETA 00:02"),
            "{l}"
        );
        assert_eq!(human(1536), "1.5 KB");
    }
}

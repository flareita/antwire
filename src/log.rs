//! Where the program's log goes: standard error with the time for
//! `antwire serve`, the file `antwire.log` when a screen is drawn. Lines
//! never land on top of the interface or of a room.

use pheromone::{Level, Log};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// A log file longer than this becomes `antwire.log.1`.
const MAX_LOG: u64 = 1024 * 1024;

/// False once the interface or a room took the terminal. Until then the
/// file log also shows its lines, such as the name claim at first start.
static TERMINAL_FREE: AtomicBool = AtomicBool::new(true);

/// The interface or a room takes the terminal: nothing more is shown there.
pub fn screen_taken() {
    TERMINAL_FREE.store(false, Ordering::Relaxed);
}

/// Lines on standard error, each with the time. `debug` adds the noise.
pub fn stderr(debug: bool) -> Log {
    Log::new(move |level, msg| {
        if debug || level == Level::Info {
            eprintln!("{} {msg}", stamp(now()));
        }
    })
}

/// Lines appended to `path`, kept to about `MAX_LOG` bytes and one older
/// file.
pub fn file(path: &Path, debug: bool) -> Log {
    let out = Mutex::new(LogFile::open(path));
    Log::new(move |level, msg| {
        if !debug && level == Level::Debug {
            return;
        }
        if TERMINAL_FREE.load(Ordering::Relaxed) && level == Level::Info {
            eprintln!("· {msg}");
        }
        out.lock().unwrap().write(&format!("{} {msg}\n", stamp(now())));
    })
}

struct LogFile {
    path: PathBuf,
    file: Option<File>,
    size: u64,
}

impl LogFile {
    fn open(path: &Path) -> LogFile {
        let mut f = LogFile { path: path.to_path_buf(), file: None, size: 0 };
        f.reopen();
        f
    }

    fn reopen(&mut self) {
        self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
        self.size = self.file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
    }

    fn write(&mut self, line: &str) {
        if self.size >= MAX_LOG {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
            self.reopen();
        }
        // A log that cannot be written must not stop the node.
        if let Some(f) = &mut self.file
            && f.write_all(line.as_bytes()).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `2026-12-19 10:12:03Z`, in UTC: no time zone data is needed.
pub fn stamp(t: u64) -> String {
    let d = crate::calendar::date(t as i64);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z", d.year, d.month, d.day, d.hour, d.minute, d.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_dates() {
        assert_eq!(stamp(0), "1970-01-01 00:00:00Z");
        assert_eq!(stamp(951_782_400), "2000-02-29 00:00:00Z");
        assert_eq!(stamp(1_797_675_123), "2026-12-19 10:12:03Z");
    }

    #[test]
    fn the_file_keeps_one_older_part() {
        let dir = std::env::temp_dir().join(format!("antwire-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("antwire.log");
        screen_taken();
        let log = file(&path, false);
        log.write(Level::Debug, "noise");
        let line = "x".repeat(1000);
        for _ in 0..1100 {
            log.write(Level::Info, &line);
        }
        let now = std::fs::read_to_string(&path).unwrap();
        let old = std::fs::read_to_string(dir.join("antwire.log.1")).unwrap();
        assert!(!old.contains("noise"), "debug lines are left out");
        assert!(old.len() as u64 >= MAX_LOG && (now.len() as u64) < MAX_LOG);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

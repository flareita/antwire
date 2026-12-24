//! Who entered our room lately, so the sysop can block somebody who already
//! left. One line per visit in `visitors`: fingerprint without spaces, name
//! and Unix time. Never an address.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Visitors kept, the newest.
const MAX_VISITORS: usize = 1000;
/// Visits are only added to the file. Past this size it is written again
/// with the last visit of each visitor.
const MAX_FILE: u64 = 160 * 1024;

pub struct Visit {
    /// Without spaces.
    pub fingerprint: String,
    pub name: String,
    pub at: u64,
}

pub struct Visitors {
    path: PathBuf,
    /// One writer at a time.
    lock: Mutex<()>,
}

impl Visitors {
    pub fn new(dir: &Path) -> Visitors {
        Visitors { path: dir.join("visitors"), lock: Mutex::new(()) }
    }

    /// The last visit of each visitor, newest first.
    pub fn list(&self) -> Vec<Visit> {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        let mut seen = HashSet::new();
        text.lines()
            .rev()
            .filter_map(|l| {
                let mut w = l.split_whitespace();
                let (fp, name, at) = (w.next()?, w.next()?, w.next()?.parse().ok()?);
                let id = pheromone::parse_fingerprint(fp)?;
                seen.insert(id).then(|| Visit { fingerprint: fp.into(), name: pheromone::clean(name), at })
            })
            .take(MAX_VISITORS)
            .collect()
    }

    /// A visit that cannot be written is only missing from the list.
    pub fn add(&self, fingerprint: &str, name: &str, at: u64) {
        let _one = self.lock.lock().unwrap();
        let fp: String = fingerprint.split_whitespace().collect();
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) else {
            return;
        };
        let _ = f.write_all(format!("{fp} {name} {at}\n").as_bytes());
        if f.metadata().is_ok_and(|m| m.len() > MAX_FILE) {
            drop(f);
            let text: String = self
                .list()
                .iter()
                .rev()
                .map(|v| format!("{} {} {}\n", v.fingerprint, v.name, v.at))
                .collect();
            let tmp = self.path.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }
}

static VISITORS: OnceLock<Visitors> = OnceLock::new();

/// Keeps the visitors in this configuration folder, once per process.
pub fn init(dir: &Path) {
    let _ = VISITORS.set(Visitors::new(dir));
}

/// Someone entered the room now. Nothing before `init`.
pub fn entered(fingerprint: &str, name: &str) {
    if let Some(v) = VISITORS.get() {
        v.add(fingerprint, name, crate::log::now());
    }
}

/// See `Visitors::list`. Empty before `init`.
pub fn list() -> Vec<Visit> {
    VISITORS.get().map(Visitors::list).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_visit_of_each_visitor_is_kept() {
        let dir = std::env::temp_dir().join(format!("antwire-visitors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let v = Visitors::new(&dir);
        assert!(v.list().is_empty());
        v.add(&format!("{:032x}", 1).replace("0000 ", ""), "ada@00000", 10);
        v.add(&format!("{:032x}", 2), "giulia@00000", 20);
        v.add(&format!("{:032x}", 1), "blaze@00000", 30);
        let l = v.list();
        assert_eq!(
            l.iter().map(|v| (v.name.as_str(), v.at)).collect::<Vec<_>>(),
            [("blaze@00000", 30), ("giulia@00000", 20)]
        );
        // The file stays small and the newest stay.
        for i in 0..6000u64 {
            v.add(&format!("{i:032x}"), "ant@00000", 100 + i);
        }
        assert!(std::fs::metadata(dir.join("visitors")).unwrap().len() <= MAX_FILE);
        let l = v.list();
        assert_eq!((l.len(), l[0].at), (MAX_VISITORS, 6099));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

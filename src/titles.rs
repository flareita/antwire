//! Titles of the rooms we visited. A room sends its title at the start of
//! every visit and we remember it here, by fingerprint. The lists show a
//! title only for rooms we entered: nothing a stranger writes reaches the
//! screen before we chose to visit it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The longest title, in characters.
pub const MAX_TITLE: usize = 32;

/// At most this many titles are kept. Past it the oldest one goes.
const MAX_TITLES: usize = 1000;

/// A title as it may be shown: no control, bidi or invisible characters,
/// single spaces, at most `MAX_TITLE` characters.
pub fn tidy(title: &str) -> String {
    let words = pheromone::clean(title);
    let one: String = words.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(MAX_TITLE).collect()
}

/// The titles saved in a file, one per line: fingerprint without spaces,
/// a space, the title. The last line for a fingerprint is the newest.
pub struct Titles {
    path: PathBuf,
    /// Oldest first.
    list: Mutex<Vec<(String, String)>>,
}

impl Titles {
    pub fn load(path: &Path) -> Titles {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut map: HashMap<String, usize> = HashMap::new();
        let mut list: Vec<(String, String)> = Vec::new();
        for line in text.lines() {
            let Some((fp, title)) = line.split_once(' ') else { continue };
            let (fp, title) = (key(fp), tidy(title));
            if fp.is_empty() || title.is_empty() {
                continue;
            }
            match map.get(&fp).copied() {
                Some(i) => list[i].1 = title,
                None => {
                    map.insert(fp.clone(), list.len());
                    list.push((fp, title));
                }
            }
        }
        let extra = list.len().saturating_sub(MAX_TITLES);
        list.drain(..extra);
        Titles { path: path.to_path_buf(), list: Mutex::new(list) }
    }

    /// The title of the room with this fingerprint, or "".
    pub fn get(&self, fingerprint: &str) -> String {
        let fp = key(fingerprint);
        let list = self.list.lock().unwrap();
        list.iter().find(|(f, _)| *f == fp).map(|(_, t)| t.clone()).unwrap_or_default()
    }

    /// What the room with this fingerprint just sent. An empty title
    /// forgets the old one. The file is written again only on a change.
    pub fn set(&self, fingerprint: &str, title: &str) {
        let (fp, title) = (key(fingerprint), tidy(title));
        let mut list = self.list.lock().unwrap();
        let at = list.iter().position(|(f, _)| *f == fp);
        if at.map(|i| list[i].1.as_str()) == Some(title.as_str()) || (at.is_none() && title.is_empty()) {
            return;
        }
        if let Some(i) = at {
            list.remove(i);
        }
        if !title.is_empty() {
            list.push((fp, title));
        }
        let extra = list.len().saturating_sub(MAX_TITLES);
        list.drain(..extra);
        let text: String = list.iter().map(|(f, t)| format!("{f} {t}\n")).collect();
        // Losing a title costs nothing: the next visit brings it back.
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
}

/// A fingerprint without spaces, in lower case.
fn key(fingerprint: &str) -> String {
    fingerprint.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

static TITLES: OnceLock<Titles> = OnceLock::new();

/// Loads the titles of this configuration folder, once per process.
pub fn init(dir: &Path) {
    let _ = TITLES.set(Titles::load(&dir.join("titles")));
}

/// The title of a room we visited, or "". Always "" before `init`.
pub fn of(fingerprint: &str) -> String {
    TITLES.get().map(|t| t.get(fingerprint)).unwrap_or_default()
}

/// Remembers the title a room sent. Nothing before `init`.
pub fn remember(fingerprint: &str, title: &str) {
    if let Some(t) = TITLES.get() {
        t.set(fingerprint, title);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_tidied() {
        assert_eq!(tidy("  Winter \t Wonderlands  "), "Winter Wonderlands");
        let evil = tidy("evil\x1b[2Jtitle\u{202e}\u{200b}");
        assert!(evil.starts_with("evil") && evil.chars().all(|c| !c.is_control()), "{evil:?}");
        assert!(!evil.contains('\u{202e}') && !evil.contains('\u{200b}'), "{evil:?}");
        assert_eq!(tidy(&"x".repeat(100)).chars().count(), MAX_TITLE);
        assert_eq!(tidy(&"è".repeat(100)).chars().count(), MAX_TITLE);
    }

    #[test]
    fn titles_are_remembered_by_fingerprint() {
        let dir = std::env::temp_dir().join(format!("antwire-titles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("titles");
        let t = Titles::load(&path);
        assert_eq!(t.get("3f9a 07c2"), "");
        t.set("3f9a 07c2", "Winter Wonderlands");
        t.set("aaaa bbbb", "Guess");
        // Spaces and case do not matter.
        assert_eq!(t.get("3F9A07C2"), "Winter Wonderlands");
        // Saved, and a newer title replaces the old one.
        t.set("3f9a07c2", "Winter Wonderlands BBS");
        let again = Titles::load(&path);
        assert_eq!(again.get("3f9a 07c2"), "Winter Wonderlands BBS");
        assert_eq!(again.get("aaaabbbb"), "Guess");
        // An empty title forgets it.
        again.set("aaaabbbb", "");
        assert_eq!(Titles::load(&path).get("aaaabbbb"), "");
        // A broken file loses its broken lines only.
        std::fs::write(&path, "nospace\n\n3f9a07c2 ok\n").unwrap();
        assert_eq!(Titles::load(&path).get("3f9a07c2"), "ok");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

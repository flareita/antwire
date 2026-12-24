//! Nodes marked by the person at the interface: the favorites and the
//! blocked ones. Each kind is a file of its own next to `antwire.ini`, one
//! node per line: fingerprint without spaces, a space, the name it had. The
//! fingerprint counts, the name is there for who reads the file.

use anyhow::{Context, Result, bail};
use pheromone::{Ant, Target};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// At most this many nodes in one file. Past it a new one is refused: a
/// blocked node must not come back because another one was blocked.
const MAX_MARKS: usize = 1000;

/// What stands next to the name of a favorite.
pub const STAR: &str = "*";

/// The nodes marked in one file. Without a file they last as long as the
/// process. Another antwire, such as `antwire block` on a server, may change
/// the file meanwhile.
#[derive(Default)]
pub struct Marks {
    path: Option<PathBuf>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Name by fingerprint.
    list: BTreeMap<String, String>,
    /// Time and size of the file as we last read or wrote it.
    stamp: Option<(SystemTime, u64)>,
    /// Marked by somebody else since `take_added`.
    added: Vec<String>,
}

impl Marks {
    /// A file that is there and cannot be read is an error: starting
    /// without it would let the blocked nodes in.
    pub fn load(path: &Path) -> Result<Marks> {
        let stamp = stamp(path);
        let state = State { list: read(path)?, stamp, added: Vec::new() };
        Ok(Marks { path: Some(path.to_path_buf()), state: Mutex::new(state) })
    }

    pub fn has(&self, fingerprint: &str) -> bool {
        self.state.lock().unwrap().list.contains_key(&plain(fingerprint))
    }

    /// Fingerprint and name of every node marked.
    pub fn all(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().list.iter().map(|(f, n)| (f.clone(), n.clone())).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().unwrap().list.is_empty()
    }

    /// Takes what changed in the file. The nodes somebody else marked since
    /// the last call are given back.
    pub fn take_added(&self) -> Vec<String> {
        let mut s = self.state.lock().unwrap();
        self.follow(&mut s);
        std::mem::take(&mut s.added)
    }

    /// Reads the file again if it changed. One that cannot be read changes
    /// nothing and is tried again the next time.
    fn follow(&self, s: &mut State) {
        let Some(path) = &self.path else { return };
        let now = stamp(path);
        if now == s.stamp {
            return;
        }
        if let Ok(list) = read(path) {
            s.added.extend(list.keys().filter(|fp| !s.list.contains_key(*fp)).cloned());
            (s.list, s.stamp) = (list, now);
        }
    }

    /// Marks a node or takes the mark away. When the file cannot be written
    /// the change still holds until the program ends.
    pub fn set(&self, fingerprint: &str, name: &str, on: bool) -> Result<()> {
        let fp = plain(fingerprint);
        let mut s = self.state.lock().unwrap();
        self.follow(&mut s);
        if on {
            if !s.list.contains_key(&fp) && s.list.len() >= MAX_MARKS {
                bail!("the list is full, {MAX_MARKS} nodes");
            }
            s.list.insert(fp, name.to_string());
        } else if s.list.remove(&fp).is_none() {
            return Ok(());
        }
        let Some(path) = &self.path else { return Ok(()) };
        let text: String = s.list.iter().map(|(f, n)| format!("{f} {n}\n")).collect();
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text)
            .and_then(|_| {
                keep_owner(&tmp, path);
                std::fs::rename(&tmp, path)
            })
            .with_context(|| format!("not saved in {}", path.display()))?;
        s.stamp = stamp(path);
        Ok(())
    }
}

fn read(path: &Path) -> Result<BTreeMap<String, String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|l| {
            let (fp, name) = l.trim().split_once(' ').unwrap_or((l.trim(), ""));
            pheromone::parse_fingerprint(fp)?;
            Some((plain(fp), pheromone::clean(name.trim())))
        })
        .collect())
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Root may block somebody on a node that runs as another user: the file
/// goes to the owner of the folder, or the node could not read it.
#[cfg(unix)]
fn keep_owner(tmp: &Path, path: &Path) {
    use std::os::unix::fs::{MetadataExt, chown};
    let folder = path.parent().and_then(|d| std::fs::metadata(d).ok());
    if let (Some(d), Ok(t)) = (folder, std::fs::metadata(tmp))
        && d.uid() != t.uid()
    {
        let _ = chown(tmp, Some(d.uid()), Some(d.gid()));
    }
}

#[cfg(not(unix))]
fn keep_owner(_: &Path, _: &Path) {}

/// A fingerprint without spaces, in lower case.
fn plain(fingerprint: &str) -> String {
    fingerprint.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// Favorites first and blocked nodes last. Within each group the order
/// stays.
pub fn arrange(ants: &mut [Ant], gate: &crate::gate::Gate) {
    ants.sort_by_cached_key(|a| {
        if gate.blocked.has(&a.fingerprint) {
            2
        } else if gate.favorites.has(&a.fingerprint) {
            0
        } else {
            1
        }
    });
}

/// The one node that `target` names among `nodes`, each a fingerprint and
/// a name@digits: by name@digits, by a name only one of them has or by
/// fingerprint. An error says why there is none.
pub fn pick(target: &str, nodes: &[(String, String)]) -> Result<(String, String)> {
    let wanted = pheromone::parse_target(target)?;
    let found: Vec<_> = nodes
        .iter()
        .filter(|(fp, handle)| match &wanted {
            Target::Fingerprint(id) => pheromone::parse_fingerprint(fp) == Some(*id),
            Target::Handle { digits, .. } => plain(fp).starts_with(digits.as_str()),
            Target::Name(n) => handle.split('@').next() == Some(n.as_str()),
            Target::Address(_) => false,
        })
        .collect();
    match found.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!("no {} here, give name@digits or a fingerprint", pheromone::clean(target)),
        many => bail!("which one? {}", many.iter().map(|(_, h)| h.as_str()).collect::<Vec<_>>().join("  ")),
    }
}

/// Like `pick`. A fingerprint nobody here has is taken as it is.
pub fn pick_any(target: &str, nodes: &[(String, String)]) -> Result<(String, String)> {
    pick(target, nodes).or_else(|e| match pheromone::parse_fingerprint(target) {
        Some(_) => Ok((plain(target), plain(target))),
        None => Err(e),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "3f9a 07c2 0000 0000 0000 0000 0000 0001";
    const B: &str = "3f9a 1111 0000 0000 0000 0000 0000 0002";

    #[test]
    fn marks_are_saved_by_fingerprint() {
        let dir = std::env::temp_dir().join(format!("antwire-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blocked");
        let m = Marks::load(&path).unwrap();
        assert!(!m.has(A));
        m.set(A, "ada@3f9a0", true).unwrap();
        m.set(B, "giulia@3f9a1", true).unwrap();
        let again = Marks::load(&path).unwrap();
        assert!(again.has(A) && again.has(&A.replace(' ', "").to_uppercase()));
        again.set(A, "", false).unwrap();
        let last = Marks::load(&path).unwrap();
        assert!(!last.has(A) && last.has(B));
        // Broken lines are skipped, a fingerprint alone is enough.
        std::fs::write(&path, format!("junk\n\n{}\n", A.replace(' ', ""))).unwrap();
        assert_eq!(Marks::load(&path).unwrap().all().len(), 1);
        // A file that cannot be read is not an empty list.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(Marks::load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn changes_of_another_antwire_are_followed() {
        let dir = std::env::temp_dir().join(format!("antwire-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blocked");
        let (serve, command) = (Marks::load(&path).unwrap(), Marks::load(&path).unwrap());
        command.set(A, "ada@3f9a0", true).unwrap();
        assert_eq!(serve.take_added(), [A.replace(' ', "")]);
        assert!(serve.has(A) && serve.take_added().is_empty());
        // Neither loses what the other wrote, and our own marks are not news.
        serve.set(B, "giulia@3f9a1", true).unwrap();
        command.set(A, "", false).unwrap();
        assert!(serve.take_added().is_empty());
        assert!(!serve.has(A) && serve.has(B) && command.has(B));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_full_list_forgets_nobody() {
        let m = Marks::default();
        for i in 0..MAX_MARKS {
            m.set(&format!("{i:032x}"), "x", true).unwrap();
        }
        assert!(m.set(A, "ada", true).is_err());
        assert!(m.has(&format!("{:032x}", 0)) && !m.has(A));
    }

    #[test]
    fn a_target_picks_one_node() {
        let nodes: Vec<_> =
            [(A, "ada@3f9a0"), (B, "ada@3f9a1")].map(|(f, h)| (f.to_string(), h.to_string())).into();
        assert_eq!(pick("ada@3f9a1", &nodes).unwrap().0, B);
        assert_eq!(pick(A, &nodes).unwrap().1, "ada@3f9a0");
        assert!(pick("ada", &nodes).unwrap_err().to_string().contains("which one"));
        assert_eq!(pick("ada", &nodes[..1]).unwrap().0, A);
        assert!(pick("nobody", &nodes).is_err());
    }
}

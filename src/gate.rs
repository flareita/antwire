//! Who may call and visit. A blocked node is refused by its key. A new key
//! costs a few seconds, so for a while after a block the nodes we never saw
//! before wait too.

use crate::bbs::Room;
use crate::marks::Marks;
use anyhow::Result;
use pheromone::{Node, PublicId};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often a server looks for changes made by `antwire block`.
const FOLLOW_EVERY: Duration = Duration::from_secs(2);

/// How long new nodes wait after a block.
pub const NEW_WAIT: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub struct Gate {
    /// Shown first, with a star. They never wait.
    pub favorites: Marks,
    pub blocked: Marks,
    /// Set by a block, only in memory.
    wait: Mutex<Option<Wait>>,
}

struct Wait {
    until: Instant,
    /// Fingerprints of the nodes seen before the block.
    before: HashSet<[u8; 16]>,
}

/// Why a node is refused, for the log.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Blocked,
    New,
}

impl Gate {
    pub fn load(dir: &Path) -> Result<Gate> {
        Ok(Gate {
            favorites: Marks::load(&dir.join("favorites"))?,
            blocked: Marks::load(&dir.join("blocked"))?,
            wait: Mutex::new(None),
        })
    }

    /// Someone was just blocked: from now on only the nodes with these
    /// fingerprints get in at once. A block during a wait makes it longer
    /// and lets in nobody who came after the first one.
    pub fn hold_new<'a>(&self, seen: impl Iterator<Item = &'a str>, now: Instant) {
        let mut wait = self.wait.lock().unwrap();
        let until = now + NEW_WAIT;
        match wait.as_mut().filter(|w| now < w.until) {
            Some(w) => w.until = until,
            None => {
                *wait = Some(Wait { until, before: seen.filter_map(pheromone::parse_fingerprint).collect() })
            }
        }
    }

    /// The node `fingerprint` was just blocked: it leaves the room and the
    /// nodes never seen before wait. Seen are those of the colony, the last
    /// visitors of the room and `also`.
    pub fn shut_out(&self, node: &Node, room: Option<&Arc<Room>>, fingerprint: &str, also: &[String]) {
        let mut seen: Vec<String> = node.colony().into_iter().map(|a| a.fingerprint).collect();
        seen.extend(crate::visitors::list().into_iter().map(|v| v.fingerprint));
        self.hold_new(seen.iter().chain(also).map(String::as_str), Instant::now());
        if let (Some(room), Some(id)) = (room, pheromone::parse_fingerprint(fingerprint)) {
            room.send_away(&id);
        }
    }

    /// The nodes another antwire blocked meanwhile. When it left nobody
    /// blocked the wait ends.
    pub fn follow(&self) -> Vec<String> {
        self.favorites.take_added();
        let added = self.blocked.take_added();
        if self.blocked.is_empty() {
            self.stop_holding();
        }
        added
    }

    /// Follows the changes for a server, in a thread of its own.
    pub fn watch(self: &Arc<Self>, node: &Arc<Node>, room: Option<Arc<Room>>) {
        let (gate, node) = (Arc::clone(self), Arc::clone(node));
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(FOLLOW_EVERY);
                for fp in gate.follow() {
                    gate.shut_out(&node, room.as_ref(), &fp, &[]);
                    node.log(&format!("{fp} blocked, new ants wait {} minutes", NEW_WAIT.as_secs() / 60));
                }
            }
        });
    }

    /// Ends the wait.
    pub fn stop_holding(&self) {
        *self.wait.lock().unwrap() = None;
    }

    /// Whether a node may come in. `known` when we talked with it before.
    pub fn check(&self, key: &PublicId, known: bool, now: Instant) -> Result<(), Refused> {
        let fp = pheromone::fingerprint(key);
        if self.blocked.has(&fp) {
            return Err(Refused::Blocked);
        }
        if known || self.favorites.has(&fp) {
            return Ok(());
        }
        let mut wait = self.wait.lock().unwrap();
        if wait.as_ref().is_some_and(|w| now >= w.until) {
            *wait = None;
        }
        match &*wait {
            Some(w) if !w.before.contains(&key.as_bytes()[..16]) => Err(Refused::New),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pheromone::testing::ident;

    #[test]
    fn new_nodes_wait_after_a_block() {
        let g = Gate::default();
        let (pest, old, new, friend) = (ident(1), ident(2), ident(3), ident(4));
        let fp = |i: &pheromone::Identity| pheromone::fingerprint(i.public());
        let t0 = Instant::now();
        assert_eq!(g.check(new.public(), false, t0), Ok(()));

        g.blocked.set(&fp(&pest), "pest@1", true).unwrap();
        g.favorites.set(&fp(&friend), "friend@1", true).unwrap();
        g.hold_new([fp(&pest), fp(&old)].iter().map(String::as_str), t0);
        assert_eq!(g.check(pest.public(), true, t0), Err(Refused::Blocked));
        assert_eq!(g.check(old.public(), false, t0), Ok(()));
        assert_eq!(g.check(new.public(), false, t0), Err(Refused::New));
        assert_eq!(g.check(new.public(), true, t0), Ok(()), "we talked before");
        assert_eq!(g.check(friend.public(), false, t0), Ok(()));

        // A second block makes the wait longer. Who came in between is new.
        let t1 = t0 + NEW_WAIT / 2;
        g.hold_new([fp(&new)].iter().map(String::as_str), t1);
        assert_eq!(g.check(new.public(), false, t0 + NEW_WAIT), Err(Refused::New));
        assert_eq!(g.check(old.public(), false, t0 + NEW_WAIT), Ok(()));
        assert_eq!(g.check(new.public(), false, t1 + NEW_WAIT), Ok(()));
        assert_eq!(g.check(pest.public(), false, t1 + NEW_WAIT), Err(Refused::Blocked));

        g.hold_new(std::iter::empty(), t1 + NEW_WAIT);
        g.stop_holding();
        assert_eq!(g.check(new.public(), false, t1 + NEW_WAIT), Ok(()));
    }
}

//! The antwire program: the interface, BBS rooms, chats and files on top
//! of the pheromone protocol.

mod bbs;
mod calendar;
mod cept;
mod chat;
mod config;
mod cp437;
mod edit;
mod files;
mod gate;
mod geo;
mod ini;
mod keyfile;
mod log;
mod marks;
mod proto;
mod term;
mod titles;
mod tui;
mod visitors;

#[cfg(test)]
mod colony_tests;

use anyhow::{Result, bail};
use pheromone::{Identity, Node};
use std::path::PathBuf;

/// Shown by --help, --version and the interface.
pub const COPYRIGHT: &str = "Copyright (c) 2026 flare (antwire.flare.it)";

const USAGE: &str = "\
antwire: a small encrypted network for chat, files and BBS rooms

Usage:
  antwire                 open the interface: chat, files and BBS rooms
                          (F1 home, F2-F9 tabs, Ctrl+Q quits)
  antwire nick <name>     choose the name others see, before @ and the
                          first digits of the fingerprint
  antwire id              show this node's name and fingerprint
  antwire serve           run without interface (seed or BBS host, no chats)
  antwire room <folder>   try a BBS room locally
  antwire check <folder>  check a BBS room for errors before trying it
  antwire bbs <name>      visit the BBS room of a node, by name@digits,
                          by name, by fingerprint or at host:port
  antwire ants            list the known nodes
  antwire visitors        list who entered your room lately
  antwire block <name@digits>
                          refuse every call and visit of a node, also while
                          antwire serve runs
  antwire unblock [name@digits]
                          let it back, or list the blocked nodes
  antwire export <file>   write this node's identity and name to a file
  antwire import <file>   read an identity and name from a file

Options:
  -c, --config <file>     configuration file (default: antwire.ini in the
                          platform configuration folder)
  -v, --verbose           log failed handshakes and gossip too
      --replace           with import: replace an existing identity
                          (keeps a .bak copy)
  -h, --help              show this help
  -V, --version           show the version

Copyright (c) 2026 flare (antwire.flare.it)
";

fn main() {
    if let Err(e) = run() {
        eprintln!("antwire: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut config_path: Option<PathBuf> = None;
    let mut verbose = false;
    let mut replace = false;
    let mut words = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("antwire {}\n{COPYRIGHT}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-v" | "--verbose" => verbose = true,
            "--replace" => replace = true,
            "-c" | "--config" => match args.next() {
                Some(p) => config_path = Some(PathBuf::from(p)),
                None => bail!("{a} needs a file"),
            },
            "-n" | "--name" => bail!("--name is gone in 2.0: choose the name with antwire nick <name>"),
            _ if a.starts_with('-') => bail!("unknown option {a}, see --help"),
            _ => words.push(a),
        }
    }

    // Checking a room needs no identity or configuration.
    if let ["check", folder] = words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        return bbs::check(std::path::Path::new(folder));
    }

    let config_path = config_path.unwrap_or_else(|| config::default_dir().join("antwire.ini"));
    let dir = config_path.parent().map(PathBuf::from).unwrap_or_default();
    let words_ref = words.iter().map(String::as_str).collect::<Vec<_>>();
    match words_ref.as_slice() {
        ["export", file] => {
            if !config_path.exists() {
                bail!("no configuration at {}", config_path.display());
            }
            let cfg = config::Config::load_or_create(&config_path, "ant")?;
            let fp = keyfile::export(&dir, &cfg.name, std::path::Path::new(file))?;
            println!("exported {} ({fp}) to {file}", cfg.name);
            println!(
                "Keep {file} secret: it holds the private key, anyone with it is {}. Run the \
                 identity in one place at a time.",
                cfg.name
            );
            return Ok(());
        }
        ["import", file] => {
            let fp = keyfile::import(&dir, &config_path, std::path::Path::new(file), replace)?;
            let cfg = config::Config::load_or_create(&config_path, "ant")?;
            println!("imported {} ({fp}) into {}", cfg.name, dir.display());
            println!("Stop the node this identity came from: it must run in one place at a time.");
            return Ok(());
        }
        ["visitors" | "block" | "unblock", ..] => {
            // Without this a wrong folder would get a new node and a block
            // that nobody reads.
            if !config_path.exists() {
                bail!("no configuration at {}, say where it is with -c", config_path.display());
            }
            return marked(&dir, words_ref[0], &words_ref[1..].join(" "));
        }
        _ => {}
    }
    let id = load_identity(&dir)?;
    titles::init(&dir);
    visitors::init(&dir);
    if let ["nick", name] = words_ref.as_slice() {
        let name = name.to_ascii_lowercase();
        config::set_name(&config_path, &name)?;
        println!("This node is now {}.", pheromone::handle(&name, id.public().as_bytes()));
        println!("Restart antwire if it runs, or type /nick {name} in its interface.");
        return Ok(());
    }
    let cfg = config::Config::load_or_create(&config_path, "ant")?;

    let gate = std::sync::Arc::new(gate::Gate::load(&dir)?);

    // The interface and room visits draw on the terminal: their log goes
    // to a file. A server logs on standard error.
    let file_log = || log::file(&dir.join("antwire.log"), verbose);
    let node = |background: bool, log: pheromone::Log| {
        let country = if cfg.geolocate {
            geo::country().unwrap_or_else(|| cfg.country.clone())
        } else {
            cfg.country.clone()
        };
        proto::start(cfg.settings(&country, log), id.clone(), dir.clone(), background)
    };
    match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["id"] => {
            println!("name         {}", pheromone::handle(&cfg.name, id.public().as_bytes()));
            println!("fingerprint  {}", id.fingerprint());
            println!("port         {}", cfg.port);
            println!("config       {}", config_path.display());
            Ok(())
        }
        ["ants"] => {
            let mut list = pheromone::cached_colony(proto::NETWORK, proto::KEY_BITS, &dir, &id);
            marks::arrange(&mut list, &gate);
            if list.is_empty() {
                println!("No ants known yet. Run antwire or antwire serve for a while.");
            } else {
                let active = list.iter().filter(|a| a.online).count();
                println!(" colony {active}/{}", pheromone::MAX_ANTS);
            }
            for a in list {
                println!("{}", tui::ant_line(&a, &gate));
            }
            Ok(())
        }
        [] => {
            let room = open_room(&cfg, &id)?;
            let (node, sessions) = node(true, file_log())?;
            tui::run(node, sessions, room, cfg.downloads.clone(), config_path.clone(), gate)?;
            // Background threads may still wait on the network.
            std::process::exit(0)
        }
        ["serve"] => {
            let room = open_room(&cfg, &id)?;
            let (node, sessions) = node(true, log::stderr(verbose))?;
            let hosting = if room.is_some() { ", hosting a BBS room" } else { "" };
            eprintln!(
                "antwire {} serving as {} on port {}{hosting}.",
                env!("CARGO_PKG_VERSION"),
                node.handle(),
                node.port()
            );
            // The first gossip round and the port mapping take a few seconds.
            let start = std::time::Instant::now();
            while !node.probed() && start.elapsed() < std::time::Duration::from_secs(20) {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            eprintln!("· {}", node.status());
            if !node.is_router() {
                eprintln!(
                    "WARNING: other nodes cannot reach this one on TCP port {}. It runs as a user \
                     behind its routers and helps nobody else connect. To serve as a router \
                     forward that port to this machine and open it in the firewall.",
                    node.port()
                );
            }
            // Ctrl+C or a stop from the system: say goodbye and give the
            // gateway its port back.
            let n = std::sync::Arc::clone(&node);
            ctrlc::set_handler(move || {
                eprintln!("Stopping.");
                n.goodbye(pheromone::GOODBYE_WAIT);
                std::process::exit(0);
            })?;
            let (n, r) = (std::sync::Arc::clone(&node), room.clone());
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(300));
                    let visitors = match &r {
                        Some(r) => format!(", {} in the room", r.visitors()),
                        None => String::new(),
                    };
                    eprintln!("· {}{visitors}", n.status());
                }
            });
            gate.watch(&node, room.clone());
            let n = std::sync::Arc::clone(&node);
            proto::answer(
                &node,
                sessions,
                &gate,
                std::sync::Arc::new(move |s| chat::serve_other(&n, room.as_ref(), s)),
            );
            Ok(())
        }
        ["room", folder] => bbs::try_local(
            std::path::Path::new(folder),
            bbs::Visitor {
                name: pheromone::handle(&cfg.name, id.public().as_bytes()),
                fingerprint: id.fingerprint(),
                country: cfg.country.clone(),
            },
        ),
        ["bbs", target @ ..] if !target.is_empty() => {
            // A fingerprint pasted with its spaces arrives in pieces.
            let target = target.join(" ");
            let (node, _sessions) = node(false, file_log())?;
            node.tick();
            spawn_ticks(&node);
            let visited = bbs::visit_remote(&node, &target, &cfg.downloads);
            node.goodbye(pheromone::GOODBYE_WAIT);
            visited
        }
        _ => bail!("unknown command, see --help"),
    }
}

/// `antwire visitors`, `block` and `unblock`: they work on the files of the
/// node in `dir`, which may be running.
fn marked(dir: &std::path::Path, command: &str, target: &str) -> Result<()> {
    let path = dir.join("blocked");
    let blocked = marks::Marks::load(&path)?;
    let visits = visitors::Visitors::new(dir).list();
    match (command, target) {
        ("visitors", "") => {
            if visits.is_empty() {
                println!("Nobody entered the room yet.");
            }
            // The newest last, next to the prompt.
            for v in visits.iter().take(50).rev() {
                let mark = if blocked.has(&v.fingerprint) { "blocked" } else { "" };
                println!("{}  {:<22} {mark:<7} {}", log::stamp(v.at), v.name, v.fingerprint);
            }
        }
        ("block", t) if !t.is_empty() => {
            let mut nodes: Vec<_> = visits.into_iter().map(|v| (v.fingerprint, v.name)).collect();
            let key = dir.join("identity.key");
            if key.exists() {
                let id = Identity::load_or_create(&key, proto::KEY_BITS)?;
                for a in pheromone::cached_colony(proto::NETWORK, proto::KEY_BITS, dir, &id) {
                    let seen = pheromone::parse_fingerprint(&a.fingerprint);
                    if !nodes.iter().any(|(fp, _)| pheromone::parse_fingerprint(fp) == seen) {
                        nodes.push((a.fingerprint, a.handle));
                    }
                }
            }
            let (fp, name) = marks::pick_any(t, &nodes)?;
            blocked.set(&fp, &name, true)?;
            marks::Marks::load(&dir.join("favorites"))?.set(&fp, "", false)?;
            println!("{name} is blocked, in {}.", path.display());
            println!(
                "If antwire runs there, within seconds it leaves the room and new ants wait {} minutes.",
                gate::NEW_WAIT.as_secs() / 60
            );
        }
        ("unblock", "") => {
            if blocked.is_empty() {
                println!("Nobody is blocked.");
            }
            for (fp, name) in blocked.all() {
                println!("{name:<22} {fp}");
            }
        }
        ("unblock", t) => {
            let (fp, name) = marks::pick(t, &blocked.all())?;
            blocked.set(&fp, "", false)?;
            println!("{name} is no longer blocked, in {}.", path.display());
        }
        _ => bail!("see --help"),
    }
    Ok(())
}

/// The identity of this node. A new one, or one of 1.x, needs its proof of
/// work first: a few seconds, once. A 1.x one changes fingerprint, and the
/// caches of 1.x go aside, since their keys mean nothing in 2.0.
fn load_identity(dir: &std::path::Path) -> Result<Identity> {
    let path = dir.join("identity.key");
    let size = std::fs::metadata(&path).map(|m| m.len()).ok();
    match size {
        None => eprintln!("Creating this node's identity, a few seconds..."),
        Some(32 | 64) => {
            eprintln!("antwire 2.0: this node gets a new fingerprint, a few seconds...");
            for f in ["ants.cache", "known_nodes", "hosts.cache"] {
                let from = dir.join(f);
                if from.exists() {
                    let _ = std::fs::rename(&from, dir.join(format!("{f}.1")));
                }
            }
            let _ = std::fs::remove_file(dir.join("name.claim"));
        }
        Some(_) => {}
    }
    let id = Identity::load_or_create(&path, proto::KEY_BITS)?;
    if size != Some(72) {
        eprintln!("Fingerprint {}", id.fingerprint());
    }
    Ok(id)
}

/// Keeps gossip and links going after the first round.
fn spawn_ticks(node: &std::sync::Arc<Node>) {
    let n = std::sync::Arc::clone(node);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            n.tick();
        }
    });
}

/// The configured room, checked at start so mistakes show at once.
fn open_room(cfg: &config::Config, id: &Identity) -> Result<Option<std::sync::Arc<bbs::Room>>> {
    let room = cfg.room.as_deref().map(bbs::Room::open).transpose()?;
    if let Some(r) = &room {
        r.set_sysop(&pheromone::handle(&cfg.name, id.public().as_bytes()));
        r.set_title(&cfg.title);
    }
    Ok(room)
}

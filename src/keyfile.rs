//! Plain export and import of a node's identity and name.

use crate::config;
use crate::proto::KEY_BITS;
use anyhow::{Context, Result, bail};
use pheromone::Identity;
use std::path::{Path, PathBuf};

const HEADER: &str = "antwire-key-v2";
/// Files of 1.x: the seeds without the nonce, and a name claim no longer
/// needed.
const HEADER_1: &str = "antwire-key-v1";

pub fn export(dir: &Path, name: &str, file: &Path) -> Result<String> {
    let key_path = dir.join("identity.key");
    if !key_path.exists() {
        bail!("no identity at {}", key_path.display());
    }
    let id = Identity::load_or_create(&key_path, KEY_BITS)?;
    let fp = id.fingerprint();
    let (ed, pq, nonce) = id.secrets();
    let text = format!(
        "{HEADER}\nname = {name}\nfingerprint = {fp}\nidentity = {}\nnonce = {nonce}\n",
        hex(&[ed, pq].concat())
    );
    write_new(file, text.as_bytes())?;
    Ok(fp)
}

pub fn import(dir: &Path, config_path: &Path, file: &Path, replace: bool) -> Result<String> {
    let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let (name, id) = parse(&text)?;
    let key_path = dir.join("identity.key");
    if key_path.exists() && !replace {
        bail!("{} already exists, use --replace to keep a backup and import over it", key_path.display());
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // The new identity is written aside first: a failure leaves the old
    // one in place, never a folder without an identity.
    let new_key = key_path.with_extension("key.new");
    let _ = std::fs::remove_file(&new_key);
    let (ed, pq, nonce) = id.secrets();
    write_private(&new_key, &[&ed[..], &pq[..], &nonce.to_be_bytes()].concat())?;
    if key_path.exists() {
        backup(&key_path)?;
    }
    std::fs::rename(&new_key, &key_path).with_context(|| format!("writing {}", key_path.display()))?;
    // The claim of 1.x means nothing now.
    let _ = std::fs::remove_file(dir.join("name.claim"));
    if config_path.exists() {
        let old = std::fs::read_to_string(config_path)
            .with_context(|| format!("reading {}", config_path.display()))?;
        std::fs::write(config_path, with_name(&old, &name))
            .with_context(|| format!("writing {}", config_path.display()))?;
    } else {
        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(config_path, config::template(&name))
            .with_context(|| format!("creating {}", config_path.display()))?;
    }
    Ok(id.fingerprint())
}

/// The name and identity of a key file. A file of 1.x gets its nonce
/// here and its fingerprint changes, as every 1.x identity does in 2.0:
/// the one it carries is not checked.
fn parse(text: &str) -> Result<(String, Identity)> {
    let mut lines = text.lines();
    let old = match lines.next().map(str::trim) {
        Some(HEADER) => false,
        Some(HEADER_1) => true,
        _ => bail!("not an antwire key file"),
    };
    let (mut name, mut fp, mut nonce, mut seeds) = (None, None, None, None);
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { bail!("bad key file line: {line}") };
        let v = v.trim();
        match k.trim() {
            "name" => name = Some(v.to_ascii_lowercase()),
            "fingerprint" => fp = Some(v.to_string()),
            "nonce" if !old => nonce = Some(v.parse::<u64>().context("bad nonce")?),
            "claim" if old => {}
            "identity" => seeds = Some(unhex(v).context("bad identity hex")?),
            other => bail!("unknown key file field: {other}"),
        }
    }
    let name = name.ok_or_else(|| anyhow::anyhow!("key file has no name"))?;
    if !pheromone::valid_name(&name) {
        bail!("key file has an invalid name '{name}'");
    }
    let seeds = seeds.ok_or_else(|| anyhow::anyhow!("key file has no identity"))?;
    if seeds.len() != 64 {
        bail!("key file identity must be 64 bytes");
    }
    let ed: [u8; 32] = seeds[..32].try_into().expect("32 bytes");
    let pq: [u8; 32] = seeds[32..].try_into().expect("32 bytes");
    if old {
        return Ok((name, Identity::worked(&ed, &pq, KEY_BITS)));
    }
    let nonce = nonce.ok_or_else(|| anyhow::anyhow!("key file has no nonce"))?;
    let id = Identity::from_seeds(&ed, &pq, nonce);
    if fp.as_deref() != Some(id.fingerprint().as_str()) {
        bail!("key file fingerprint does not match its identity");
    }
    if id.public().work() < KEY_BITS {
        bail!("key file nonce does not give its key the proof of work");
    }
    Ok((name, id))
}

/// Changes `[node] name` in an INI text, preserving everything else. A
/// `[node]` without a name gets one under its header, a text without
/// `[node]` gets the section at the end.
pub fn with_name(text: &str, name: &str) -> String {
    let mut out = String::new();
    let mut in_node = false;
    let mut done = false;
    // Where the name goes when `[node]` has none: after its header.
    let mut header_end = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_node = t
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("node"));
            out.push_str(line);
            out.push('\n');
            if in_node && header_end.is_none() {
                header_end = Some(out.len());
            }
            continue;
        } else if in_node
            && !done
            && let Some((k, _)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("name")
        {
            out.push_str(&format!("name = {name}"));
            out.push('\n');
            done = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    match (done, header_end) {
        (true, _) => {}
        (false, Some(at)) => out.insert_str(at, &format!("name = {name}\n")),
        (false, None) => out.push_str(&format!("[node]\nname = {name}\n")),
    }
    out
}

/// Moves `path` to the first of `.bak`, `.bak.1`, `.bak.2` and so on that
/// is free. An older backup is never overwritten: it may be the only copy
/// of an identity.
fn backup(path: &Path) -> Result<()> {
    let named = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let to = std::iter::once(".bak".to_string())
        .chain((1..).map(|i| format!(".bak.{i}")))
        .map(|s| named(&s))
        .find(|p| !p.exists())
        .expect("a free name");
    std::fs::rename(path, to).with_context(|| format!("backing up {}", path.display()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    write_private(path, data)
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        f.write_all(data)?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, data).with_context(|| format!("creating {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("antwire-keyfile-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn load(path: &Path) -> Identity {
        Identity::load_or_create(path, KEY_BITS).unwrap()
    }

    #[test]
    fn export_import_keeps_identity_and_name() {
        let a = tmp("a");
        let b = tmp("b");
        let id = load(&a.join("identity.key"));
        let fp = export(&a, "ada", &a.join("key.txt")).unwrap();
        assert_eq!(fp, id.fingerprint());
        let cfg = b.join("antwire.ini");
        import(&b, &cfg, &a.join("key.txt"), false).unwrap();
        assert_eq!(load(&b.join("identity.key")).fingerprint(), fp);
        let ini = std::fs::read_to_string(&cfg).unwrap();
        assert!(ini.contains("name = ada"));
        assert!(import(&b, &cfg, &a.join("key.txt"), false).is_err());
        assert!(import(&b, &cfg, &a.join("key.txt"), true).is_ok());
        assert!(b.join("identity.key.bak").exists());
        std::fs::remove_dir_all(a).unwrap();
        std::fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn import_updates_existing_ini_only_the_name() {
        let d = tmp("ini");
        let file = d.join("key.txt");
        std::fs::write(&file, key_text(1, 2, "ada")).unwrap();
        let cfg = d.join("antwire.ini");
        std::fs::write(&cfg, "[node]\nname = old\nport = 11011\n").unwrap();
        import(&d, &cfg, &file, false).unwrap();
        let after = std::fs::read_to_string(&cfg).unwrap();
        assert!(after.contains("name = ada\nport = 11011\n"), "{after}");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// A key file for the seeds `ed` and `pq` and the name `name`.
    fn key_text(ed: u8, pq: u8, name: &str) -> String {
        let id = Identity::worked(&[ed; 32], &[pq; 32], KEY_BITS);
        format!(
            "{HEADER}\nname = {name}\nfingerprint = {}\nidentity = {}\nnonce = {}\n",
            id.fingerprint(),
            [hex(&[ed; 32]), hex(&[pq; 32])].concat(),
            id.secrets().2
        )
    }

    #[test]
    fn a_file_of_1x_imports_with_a_new_fingerprint() {
        let d = tmp("old");
        let file = d.join("key.txt");
        let text = format!(
            "{HEADER_1}\nname = Ada\nfingerprint = 0000 0000\nclaim = 42\nidentity = {}\n",
            [hex(&[3u8; 32]), hex(&[4u8; 32])].concat()
        );
        std::fs::write(&file, text).unwrap();
        let fp = import(&d, &d.join("antwire.ini"), &file, false).unwrap();
        let id = load(&d.join("identity.key"));
        assert_eq!(id.fingerprint(), fp);
        assert_eq!(id.secrets().0, [3u8; 32], "the seeds stay");
        assert_eq!(
            fp,
            Identity::worked(&[3; 32], &[4; 32], KEY_BITS).fingerprint(),
            "the same on any computer"
        );
        assert!(std::fs::read_to_string(d.join("antwire.ini")).unwrap().contains("name = ada"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn bad_key_files_are_refused() {
        let good = key_text(1, 2, "ada");
        assert!(parse(&good).is_ok());
        let other_fp = Identity::worked(&[3; 32], &[4; 32], KEY_BITS).fingerprint();
        let fp_line = good.lines().find(|l| l.starts_with("fingerprint")).unwrap().to_string();
        let nonce_line = good.lines().find(|l| l.starts_with("nonce")).unwrap().to_string();
        let id_line = good.lines().find(|l| l.starts_with("identity")).unwrap().to_string();
        let nonce: u64 = nonce_line.rsplit(' ').next().unwrap().parse().unwrap();
        let cases = [
            ("header", good.replace(HEADER, "antwire-key-v9")),
            ("fingerprint", good.replace(&fp_line, &format!("fingerprint = {other_fp}"))),
            ("nonce", good.replace(&nonce_line, &format!("nonce = {}", nonce + 1))),
            ("no nonce", good.replace(&format!("{nonce_line}\n"), "")),
            ("claim in 2.0", format!("{good}claim = 1\n")),
            ("bad name", good.replace("name = ada", "name = A da")),
            ("short identity", good.replace(&id_line, "identity = abcd")),
            ("no identity", good.replace(&format!("{id_line}\n"), "")),
            ("field", format!("{good}colour = blue\n")),
            ("line", format!("{good}garbage\n")),
        ];
        for (what, text) in cases {
            assert!(parse(&text).is_err(), "{what}");
        }
    }

    #[test]
    fn odd_hex_fails_without_panic() {
        assert_eq!(unhex("0aff"), Some(vec![0x0a, 0xff]));
        for bad in ["0", "zz", "aéb", "éé", "a\u{1F41C}b"] {
            assert_eq!(unhex(bad), None, "{bad}");
        }
        let text = key_text(1, 2, "ada");
        let id_line = text.lines().find(|l| l.starts_with("identity")).unwrap().to_string();
        assert!(parse(&text.replace(&id_line, "identity = aéb")).is_err());
    }

    #[test]
    fn every_replaced_identity_keeps_a_backup() {
        let d = tmp("backups");
        let cfg = d.join("antwire.ini");
        let original = load(&d.join("identity.key")).fingerprint();
        let mut imported = Vec::new();
        for (i, name) in ["first", "second", "third"].into_iter().enumerate() {
            let file = d.join(format!("{name}.txt"));
            std::fs::write(&file, key_text(10 + i as u8, 20, name)).unwrap();
            imported.push(import(&d, &cfg, &file, true).unwrap());
        }
        let fp = |f: &str| load(&d.join(f)).fingerprint();
        assert_eq!(fp("identity.key"), imported[2]);
        assert_eq!(fp("identity.key.bak"), original, "the first backup survives");
        assert_eq!(fp("identity.key.bak.1"), imported[0]);
        assert_eq!(fp("identity.key.bak.2"), imported[1]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_failed_import_keeps_the_old_identity() {
        let d = tmp("fail");
        let cfg = d.join("antwire.ini");
        let before = load(&d.join("identity.key")).fingerprint();
        // The new key cannot be written: its place is taken by a folder.
        std::fs::create_dir_all(d.join("identity.key.new").join("x")).unwrap();
        let file = d.join("key.txt");
        std::fs::write(&file, key_text(5, 6, "ada")).unwrap();
        assert!(import(&d, &cfg, &file, true).is_err());
        assert_eq!(load(&d.join("identity.key")).fingerprint(), before);
        assert!(!d.join("identity.key.bak").exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_name_goes_in_the_first_node_section() {
        let cases = [
            ("[node]\nname = old\nport = 1\n", "[node]\nname = ada\nport = 1\n"),
            ("[node]\nport = 1\n[seeds]\n1 = a\n", "[node]\nname = ada\nport = 1\n[seeds]\n1 = a\n"),
            ("[seeds]\n1 = a\n[ Node ]\nport = 1\n", "[seeds]\n1 = a\n[ Node ]\nname = ada\nport = 1\n"),
            ("[seeds]\n1 = a\n", "[seeds]\n1 = a\n[node]\nname = ada\n"),
            ("; name = x\n[node]\n; name = y\nname=old\n", "; name = x\n[node]\n; name = y\nname = ada\n"),
        ];
        for (before, after) in cases {
            assert_eq!(with_name(before, "ada"), after, "{before:?}");
        }
    }
}

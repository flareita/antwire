//! `antwire.ini`: loading, defaults and the file written on first start.

use crate::ini::Ini;
use crate::proto::{FLAG_BBS, FLAG_PROGRAM, NETWORK};
use anyhow::{Context, Result, bail};
use pheromone::{Cipher, DEFAULT_PORT, Mode, Settings};
use std::path::{Path, PathBuf};

/// Seed written in a new `antwire.ini`, used only for the first contact.
pub const DEFAULT_SEED: &str = "www.flare.it:11011";

#[derive(Debug, Clone)]
pub struct Config {
    pub name: String,
    pub port: u16,
    /// ISO code, used when geolocation is off or fails.
    pub country: String,
    pub geolocate: bool,
    pub listed: bool,
    pub mode: Mode,
    /// Ask the gateway to forward our port with UPnP, NAT-PMP or PCP.
    pub upnp: bool,
    /// Only the local network: a classroom, a home.
    pub lan: bool,
    pub downloads: PathBuf,
    pub ciphers: Vec<Cipher>,
    pub seeds: Vec<String>,
    /// Room folder when this node hosts a BBS.
    pub room: Option<PathBuf>,
    /// The room is a program, such as a game, rather than a BBS.
    pub program: bool,
    /// Shown to visitors, and in their lists once they visited.
    pub title: String,
}

/// Default configuration folder of the platform.
pub fn default_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("antwire")
}

pub fn template(name: &str) -> String {
    format!(
        "\
[node]
; one word: a-z, 0-9 and -, 3 to 16 characters
name = {name}
port = {DEFAULT_PORT}
; ISO country code, used when geolocation is off or fails
country =
; yes = ask ifconfig.co for the country (it sees your IP, a VPN changes it)
geolocate = yes
; no = connect and gossip without announcing this node
listed = yes
; yes = ask the home router to forward the port (UPnP, NAT-PMP, PCP).
; A node others can reach becomes a router and its address is public
upnp = yes
; yes = talk only to this network (a classroom, a home), never to the
; internet: no geolocation, no port forwarding, seeds on this network
lan = no
downloads = ~/Downloads

[crypto]
; preferred first
ciphers = aes256-gcm, twofish-gcm, serpent-gcm

[seeds]
; public nodes asked for the colony on the first start, one per line
1 = {DEFAULT_SEED}

[bbs]
enabled = no
path = ./room
; bbs = a bulletin board with messages, files, chat and doors,
; room = any other program: a game, recipes, pages of text
kind = bbs
; at most 32 characters, shown only to those who visited the room
title =
"
    )
}

impl Config {
    /// Reads the file, creating it from the template when missing.
    pub fn load_or_create(path: &Path, default_name: &str) -> Result<Config> {
        if !path.exists() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, template(default_name))
                .with_context(|| format!("creating {}", path.display()))?;
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        Config::from_ini(&Ini::parse(&text).with_context(|| path.display().to_string())?, base)
    }

    pub fn from_ini(ini: &Ini, base: &Path) -> Result<Config> {
        // Names are lower case: Ada is ada.
        let name = ini.get("node", "name").unwrap_or("ant").to_ascii_lowercase();
        if !pheromone::valid_name(&name) {
            bail!("name '{name}' must be one word of 3 to 16 a-z, 0-9 or -");
        }
        let port = match ini.get("node", "port") {
            Some(p) => p.parse().with_context(|| format!("bad port '{p}'"))?,
            None => DEFAULT_PORT,
        };
        let country = ini.get("node", "country").unwrap_or("").to_uppercase();
        if !pheromone::valid_country(&country) {
            bail!("country '{country}' is not an ISO code such as IT or US");
        }
        let geolocate = yes(ini.get("node", "geolocate").unwrap_or("yes"))?;
        let listed = yes(ini.get("node", "listed").unwrap_or("yes"))?;
        let lan = yes(ini.get("node", "lan").unwrap_or("no"))?;
        // A local network needs neither of them, and both talk to the internet.
        let geolocate = geolocate && !lan;
        let upnp = yes(ini.get("node", "upnp").unwrap_or("yes"))? && !lan;
        // auto probes, direct is for a server with a public address (it
        // trusts the address others see), nat never serves as a router.
        let mode = match ini.get("node", "mode").unwrap_or("auto") {
            "auto" => Mode::Auto,
            "direct" => Mode::Direct,
            "nat" => Mode::Nat,
            m => bail!("mode '{m}' must be auto, direct or nat"),
        };
        let downloads = expand(ini.get("node", "downloads").unwrap_or("~/Downloads"), base);
        let ciphers = pheromone::parse_ciphers(ini.get("crypto", "ciphers").unwrap_or("aes256-gcm"))?;
        if ciphers.is_empty() {
            bail!("[crypto] ciphers lists no cipher");
        }
        let seeds = ini.section("seeds").into_iter().map(|(_, v)| v).filter(|v| !v.is_empty()).collect();
        let room = if yes(ini.get("bbs", "enabled").unwrap_or("no"))? {
            Some(expand(ini.get("bbs", "path").unwrap_or("./room"), base))
        } else {
            None
        };
        let program = match ini.get("bbs", "kind").unwrap_or("bbs") {
            "bbs" => false,
            "room" => true,
            k => bail!("[bbs] kind '{k}' must be bbs or room"),
        };
        let raw = ini.get("bbs", "title").unwrap_or("");
        let title = crate::titles::tidy(raw);
        if raw.chars().count() > crate::titles::MAX_TITLE {
            bail!("[bbs] title is longer than {} characters", crate::titles::MAX_TITLE);
        }
        Ok(Config {
            name,
            port,
            country,
            geolocate,
            mode,
            upnp,
            lan,
            listed,
            downloads,
            ciphers,
            seeds,
            room,
            program,
            title,
        })
    }
}

/// Writes `name` in `[node]` of the file at `path`, creating the file from
/// the template when missing. Everything else stays as it is.
pub fn set_name(path: &Path, name: &str) -> Result<()> {
    if !pheromone::valid_name(name) {
        bail!("name '{name}' must be one word of 3 to 16 a-z, 0-9 or -");
    }
    if !path.exists() {
        Config::load_or_create(path, name)?;
        return Ok(());
    }
    let old = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    std::fs::write(path, crate::keyfile::with_name(&old, name))
        .with_context(|| format!("writing {}", path.display()))
}

impl Config {
    /// What the protocol needs, with the country already decided.
    pub fn settings(&self, country: &str, log: pheromone::Log) -> Settings {
        let mut s = Settings::new(NETWORK, &self.name);
        s.port = self.port;
        s.country = country.to_string();
        s.listed = self.listed;
        s.upnp = self.upnp;
        s.local_only = self.lan;
        s.ciphers = self.ciphers.clone();
        s.seeds = self.seeds.clone();
        s.flags = match (&self.room, self.program) {
            (None, _) => 0,
            (Some(_), false) => FLAG_BBS,
            (Some(_), true) => FLAG_BBS | FLAG_PROGRAM,
        };
        s.mode = self.mode;
        s.log = log;
        s
    }
}

fn yes(v: &str) -> Result<bool> {
    match v.to_lowercase().as_str() {
        "yes" | "true" | "on" | "1" => Ok(true),
        "no" | "false" | "off" | "0" => Ok(false),
        _ => bail!("expected yes or no, got '{v}'"),
    }
}

/// Expands `~/` and makes relative paths relative to the config folder.
fn expand(p: &str, base: &Path) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    let path = PathBuf::from(p);
    if path.is_absolute() { path } else { base.join(path) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses() {
        let ini = Ini::parse(&template("ant-1234")).unwrap();
        let c = Config::from_ini(&ini, Path::new("/cfg")).unwrap();
        assert_eq!(c.name, "ant-1234");
        assert_eq!(c.port, 11011);
        assert!(c.listed);
        assert_eq!(c.ciphers.len(), 3);
        assert_eq!(c.seeds, vec![DEFAULT_SEED]);
        assert!(!c.lan && c.geolocate && c.upnp);
        assert!(c.room.is_none());
        assert!(!c.program);
    }

    #[test]
    fn lan_turns_off_what_talks_to_the_internet() {
        let ini = Ini::parse("[node]\nname=kid\nlan=yes\ngeolocate=yes\nupnp=yes\n").unwrap();
        let c = Config::from_ini(&ini, Path::new("/cfg")).unwrap();
        assert!(c.lan && !c.geolocate && !c.upnp);
        assert!(c.settings("IT", Default::default()).local_only);
    }

    #[test]
    fn custom_values() {
        let ini = Ini::parse(
            "[node]\nname=bob\nport=2011\ncountry=it\nlisted=no\nmode=nat\nupnp=no\n\
             [crypto]\nciphers=serpent-gcm\n[seeds]\n1=a:11\n2=b:11\n\
             [bbs]\nenabled=yes\npath=room\nkind=room\ntitle=  Guess   the Number \n",
        )
        .unwrap();
        let c = Config::from_ini(&ini, Path::new("/cfg")).unwrap();
        assert_eq!(c.port, 2011);
        assert_eq!(c.country, "IT");
        assert_eq!(c.mode, Mode::Nat);
        assert!(!c.upnp);
        assert!(!c.listed);
        assert_eq!(c.ciphers, vec![Cipher::SerpentGcm]);
        assert_eq!(c.settings("IT", Default::default()).flags, FLAG_BBS | FLAG_PROGRAM);
        assert_eq!(c.seeds, vec!["a:11", "b:11"]);
        assert_eq!(c.room, Some(PathBuf::from("/cfg/room")));
        assert!(c.program);
        assert_eq!(c.title, "Guess the Number");
    }

    #[test]
    fn rejects_bad_values() {
        let bad = |s: &str| Config::from_ini(&Ini::parse(s).unwrap(), Path::new("/")).is_err();
        assert!(bad("[node]\nport=99999\n"));
        assert!(bad("[node]\nlisted=maybe\n"));
        assert!(bad("[node]\nname=Bad Name\n"));
        assert!(bad("[node]\ncountry=XX\n"));
        assert!(bad("[node]\nmode=fast\n"));
        assert!(bad("[bbs]\nkind=door\n"));
        assert!(bad(&format!("[bbs]\ntitle={}\n", "x".repeat(33))));
        assert!(bad("[crypto]\nciphers=des\n"));
    }
}

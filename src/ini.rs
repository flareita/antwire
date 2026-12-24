//! Minimal INI parser: `[section]`, `key = value`, comments with `;` or `#`.

use anyhow::{Result, bail};

#[derive(Debug, Default)]
pub struct Ini {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Result<Ini> {
        let mut ini = Ini::default();
        ini.sections.push((String::new(), Vec::new()));
        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[') {
                let Some(name) = name.strip_suffix(']') else {
                    bail!("line {}: missing ']'", n + 1);
                };
                ini.sections.push((name.trim().to_lowercase(), Vec::new()));
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                bail!("line {}: expected 'key = value'", n + 1);
            };
            let value = strip_comment(value).trim().to_string();
            let last = ini.sections.last_mut().expect("always one section");
            last.1.push((key.trim().to_lowercase(), value));
        }
        Ok(ini)
    }

    /// Value of `key` in `section`. The last one wins when repeated.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections
            .iter()
            .rev()
            .filter(|(s, _)| s == section)
            .flat_map(|(_, e)| e.iter().rev())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// All entries of a section, merged when the section appears twice.
    pub fn section(&self, name: &str) -> Vec<(String, String)> {
        self.sections.iter().filter(|(s, _)| s == name).flat_map(|(_, e)| e.iter().cloned()).collect()
    }
}

/// Removes an inline comment that starts with " ;" or " #".
fn strip_comment(value: &str) -> &str {
    let mut cut = value.len();
    for pat in [" ;", " #", "\t;", "\t#"] {
        if let Some(i) = value.find(pat) {
            cut = cut.min(i);
        }
    }
    &value[..cut]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_and_comments() {
        let ini = Ini::parse(
            "top = 1\n; comment\n[Node]\nname = ant  ; inline\n# other\nport=11\n[node]\nport = 12\n",
        )
        .unwrap();
        assert_eq!(ini.get("", "top"), Some("1"));
        assert_eq!(ini.get("node", "name"), Some("ant"));
        assert_eq!(ini.get("node", "port"), Some("12"));
        assert_eq!(ini.section("node").len(), 3);
    }

    #[test]
    fn reports_bad_lines() {
        assert!(Ini::parse("[node\n").is_err());
        assert!(Ini::parse("[node]\njunk\n").is_err());
    }
}

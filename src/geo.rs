//! Country of this node from its public IP, through the system `curl`.

use std::process::Command;

const SERVICE: &str = "https://ifconfig.co/country-iso";

/// The ISO code ifconfig.co reports, or None if anything goes wrong.
pub fn country() -> Option<String> {
    let out = Command::new("curl").args(["-s", "-f", "--max-time", "5", SERVICE]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let code = String::from_utf8(out.stdout).ok()?.trim().to_uppercase();
    (!code.is_empty() && pheromone::valid_country(&code)).then_some(code)
}

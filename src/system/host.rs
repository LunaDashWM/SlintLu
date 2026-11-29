//! Host name, kernel and uptime.

use std::fs;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostInfo {
    pub hostname: String,
    pub kernel: String,
    /// `PRETTY_NAME` from os-release, e.g. "Arch Linux".
    pub os: String,
    /// `ID` from os-release ("cachyos"), then the systems it is like (`ID_LIKE`: "arch"), the
    /// closest first.
    pub os_ids: Vec<String>,
}

fn read_trimmed(path: &str) -> String {
    fs::read_to_string(path).map(|s| s.trim().to_owned()).unwrap_or_default()
}

fn value<'a>(os_release: &'a str, key: &str) -> Option<&'a str> {
    os_release
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(|value| value.trim().trim_matches(['"', '\'']))
}

fn os_ids(os_release: &str) -> Vec<String> {
    [value(os_release, "ID"), value(os_release, "ID_LIKE")]
        .into_iter()
        .flatten()
        .flat_map(str::split_whitespace)
        .map(str::to_lowercase)
        .collect()
}

pub fn host_info() -> HostInfo {
    let os_release = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    HostInfo {
        hostname: read_trimmed("/proc/sys/kernel/hostname"),
        kernel: read_trimmed("/proc/sys/kernel/osrelease"),
        os: value(&os_release, "PRETTY_NAME").unwrap_or("Linux").to_owned(),
        os_ids: os_ids(&os_release),
    }
}

/// Time since boot.
pub fn uptime() -> Duration {
    let seconds = read_trimmed("/proc/uptime")
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    Duration::from_secs_f64(seconds.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_os_release() {
        let release = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n";
        assert_eq!(value(release, "PRETTY_NAME"), Some("Arch Linux"));
        assert_eq!(value("ID=x", "PRETTY_NAME"), None);
        assert_eq!(os_ids(release), ["arch"]);
        assert_eq!(os_ids("ID_LIKE=\"rhel fedora\"\nID='rocky'"), ["rocky", "rhel", "fedora"]);
    }

    #[test]
    fn reads_the_running_system() {
        let info = host_info();
        assert!(!info.kernel.is_empty());
        assert!(uptime() > Duration::ZERO);
    }
}

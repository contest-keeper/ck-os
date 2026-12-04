//! `ck-agent self-test`: looks at the machine after boot and reports what the agent applied.
//!
//! The report is built from the system's own files, not from the settings file the agent read, so
//! it shows what is really on the machine.

use std::fs;
use std::path::Path;
use std::process::Command;

use ck_selftest::{Applied, Report, UnitState};

/// The services the VM test cares about.
const UNITS: [&str; 6] = [
    "ck-config",
    "ck-recorder",
    "ck-uplink",
    "ck-netlock",
    "squid",
    "ck-capture",
];

/// A test machine asks for the report with this OEM string, which QEMU can set with
/// `-smbios type=11,value=ck-selftest=1`. A real stick never has it.
const REQUEST: &str = "ck-selftest=1";

pub fn requested(root: &Path) -> bool {
    oem_string_present(root, REQUEST)
}

/// Whether the machine was started with this OEM string (`-smbios type=11,value=...` in QEMU).
pub fn oem_string_present(root: &Path, wanted: &str) -> bool {
    let Ok(entries) = fs::read_dir(root.join("sys/firmware/dmi/entries")) else {
        return false;
    };
    for entry in entries.flatten() {
        // Table type 11 holds the OEM strings.
        if !entry.file_name().to_string_lossy().starts_with("11-") {
            continue;
        }
        if let Ok(raw) = fs::read(entry.path().join("raw"))
            && oem_strings(&raw).any(|string| string == wanted.as_bytes())
        {
            return true;
        }
    }
    false
}

/// The strings of a type 11 table: after the formatted part (its length is the second byte) come
/// NUL separated strings. Whole strings are compared, so `ck-observe=10` is not `ck-observe=1`.
fn oem_strings(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    let formatted = raw.get(1).map_or(raw.len(), |len| usize::from(*len));
    raw.get(formatted..).unwrap_or_default().split(|b| *b == 0)
}

pub fn collect(root: &Path, unit_state: &dyn Fn(&str) -> UnitState) -> Report {
    Report {
        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
        uptime_seconds: uptime(root),
        applied: applied(root),
        units: UNITS.iter().map(|unit| unit_state(unit)).collect(),
    }
}

/// Asks systemd about a service. A machine without systemd answers "unknown".
pub fn systemctl_state(unit: &str) -> UnitState {
    UnitState {
        name: unit.to_owned(),
        active: systemctl("is-active", unit),
        enabled: systemctl("is-enabled", unit),
    }
}

fn systemctl(question: &str, unit: &str) -> String {
    // The answer is on stdout even when the exit code says "no", for example "inactive".
    match Command::new("systemctl").args([question, unit]).output() {
        Ok(output) => {
            let answer = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if answer.is_empty() {
                "unknown".to_owned()
            } else {
                answer
            }
        }
        Err(_) => "unknown".to_owned(),
    }
}

fn uptime(root: &Path) -> f64 {
    fs::read_to_string(root.join("proc/uptime"))
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0)
}

fn applied(root: &Path) -> Applied {
    let config = fs::read(root.join("etc/ck/config.json")).ok();
    let stored_hash = read_trimmed(root, "etc/ck/config.sha256");
    let hash_matches = match (&config, &stored_hash) {
        (Some(bytes), Some(stored)) => ck_crypto::sha256_hex(bytes) == *stored,
        _ => false,
    };
    let stick_id = config
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .and_then(|json| json.get("stick_id")?.as_str().map(str::to_owned));

    let (firefox_bookmarks, firefox_home_page) = firefox(root);
    Applied {
        stick_id,
        team: read_trimmed(root, "etc/ck/team"),
        site: read_trimmed(root, "etc/ck/site"),
        recording_mode: recording_mode(root),
        allowed_domains: allowed_domains(root),
        config_hash_matches: hash_matches,
        computer_name: read_trimmed(root, "etc/hostname"),
        running_hostname: read_trimmed(root, "proc/sys/kernel/hostname"),
        firefox_bookmarks,
        firefox_home_page,
        welcome_text: read_trimmed(root, "etc/ck/welcome.txt"),
        wallpaper_is_team_wallpaper: wallpaper_matches(root),
        bluetooth_block_requested: root.join("etc/ck/block-bluetooth").exists(),
        bluetooth_blocked: bluetooth_blocked(root),
        usb_storage_block_requested: root.join("etc/ck/block-usb-storage").exists(),
        usb_storage_blocked: ck_agent_config::usb_storage_blocked(&ck_agent_config::Root::new(
            root,
        )),
        wifi_ssid: wifi_ssid(root),
        wifi_profile_private: wifi_profile_private(root),
        netlock_enforcing: netlock_enforcing(root),
    }
}

/// Asks the kernel for the lock's rules. A unit that says "active" only says the loader ran: a later
/// `flush ruleset` would leave it active with no rules. Only on the real machine, never in a scratch root.
fn netlock_enforcing(root: &Path) -> Option<bool> {
    if root != Path::new("/") {
        return None;
    }
    let output = Command::new("nft")
        .args(["list", "table", "inet", "ck_netlock"])
        .output()
        .ok()?;
    // A missing table is an answer too: the lock is not there.
    Some(output.status.success() && lock_drops_by_default(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether the listed table drops by default in the input chain and in the output chain (each one, not two
/// anywhere), and the output chain lets the network slice out.
fn lock_drops_by_default(listing: &str) -> bool {
    let chain = |name: &str| {
        let start = listing.find(&format!("chain {name} {{"))?;
        let rest = &listing[start + 1..];
        Some(&rest[..rest.find("chain ").unwrap_or(rest.len())])
    };
    match (chain("output"), chain("input")) {
        (Some(output), Some(input)) => {
            output.contains("policy drop;")
                && output.contains("cknet.slice")
                && input.contains("policy drop;")
        }
        _ => false,
    }
}

/// Whether every Bluetooth radio is blocked, from the kernel's own files. A radio is blocked when
/// its `soft` or `hard` switch is 1. `None` when there is no Bluetooth radio.
pub fn bluetooth_blocked(root: &Path) -> Option<bool> {
    let entries = fs::read_dir(root.join("sys/class/rfkill")).ok()?;
    let mut found = false;
    let mut all_blocked = true;
    for entry in entries.flatten() {
        let folder = entry.path();
        let kind = fs::read_to_string(folder.join("type")).unwrap_or_default();
        if kind.trim() != "bluetooth" {
            continue;
        }
        found = true;
        let on = |name: &str| fs::read_to_string(folder.join(name)).is_ok_and(|v| v.trim() == "1");
        if !(on("soft") || on("hard")) {
            all_blocked = false;
        }
    }
    found.then_some(all_blocked)
}

const WIFI_CONNECTION: &str = "etc/NetworkManager/system-connections/ck-wifi.nmconnection";

/// The `ssid=` line of the connection file. Only that line is looked at: the file also holds the
/// password, which the report must never carry.
fn wifi_ssid(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join(WIFI_CONNECTION)).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("ssid="))
        .map(keyfile_unescape)
}

/// Undoes what the writer in ck-agent-config does: `\\` is a backslash, `\s` a space.
fn keyfile_unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(unix)]
fn wifi_profile_private(root: &Path) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(root.join(WIFI_CONNECTION))
        .ok()?
        .permissions()
        .mode();
    // No group or other permission bits: the low six bits are all zero.
    Some(mode.trailing_zeros() >= 6)
}

#[cfg(not(unix))]
fn wifi_profile_private(_root: &Path) -> Option<bool> {
    None
}

fn read_trimmed(root: &Path, relative: &str) -> Option<String> {
    let text = fs::read_to_string(root.join(relative)).ok()?;
    Some(text.trim().to_owned())
}

fn recording_mode(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("etc/ck/recording.conf")).ok()?;
    for line in text.lines() {
        if let Some(mode) = line.strip_prefix("MODE=") {
            return Some(mode.trim().to_owned());
        }
    }
    None
}

fn allowed_domains(root: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(root.join("etc/squid/acl_allowed_domains.txt")) else {
        return Vec::new();
    };
    let mut sites = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            sites.push(line.trim_start_matches('.').to_owned());
        }
    }
    sites
}

fn firefox(root: &Path) -> (Vec<String>, Option<String>) {
    let text = fs::read_to_string(root.join("usr/lib/firefox/distribution/policies.json")).ok();
    let policies = text
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json.get("policies").cloned());
    let Some(policies) = policies else {
        return (Vec::new(), None);
    };
    let mut titles = Vec::new();
    if let Some(bookmarks) = policies.get("Bookmarks").and_then(|b| b.as_array()) {
        for bookmark in bookmarks {
            if let Some(title) = bookmark.get("Title").and_then(|t| t.as_str()) {
                titles.push(title.to_owned());
            }
        }
    }
    let home = policies
        .get("Homepage")
        .and_then(|h| h.get("URL"))
        .and_then(|u| u.as_str())
        .map(str::to_owned);
    (titles, home)
}

/// Whether the picture the settings name, which is on the config partition, is the team wallpaper the image shows. `None` when the settings name no wallpaper.
fn wallpaper_matches(root: &Path) -> Option<bool> {
    let config = fs::read(root.join("etc/ck/config.json")).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&config).ok()?;
    let name = json.get("branding")?.get("wallpaper")?.as_str()?.to_owned();
    let on_stick = fs::read(root.join("ck-config").join(&name)).ok();
    let shown = fs::read(root.join("etc/ck/team-wallpaper.png")).ok();
    Some(on_stick.is_some() && on_stick == shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radio(root: &Path, name: &str, kind: &str, soft: &str, hard: &str) {
        let folder = root.join("sys/class/rfkill").join(name);
        fs::create_dir_all(&folder).expect("folder");
        fs::write(
            folder.join("type"),
            format!(
                "{kind}
"
            ),
        )
        .expect("type");
        fs::write(
            folder.join("soft"),
            format!(
                "{soft}
"
            ),
        )
        .expect("soft");
        fs::write(
            folder.join("hard"),
            format!(
                "{hard}
"
            ),
        )
        .expect("hard");
    }

    #[test]
    fn bluetooth_is_blocked_when_every_bluetooth_radio_is() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        assert_eq!(bluetooth_blocked(dir.path()), None, "no radios at all");

        radio(dir.path(), "rfkill0", "wlan", "0", "0");
        assert_eq!(bluetooth_blocked(dir.path()), None, "wifi does not count");

        radio(dir.path(), "rfkill1", "bluetooth", "1", "0");
        assert_eq!(bluetooth_blocked(dir.path()), Some(true));

        radio(dir.path(), "rfkill2", "bluetooth", "0", "1");
        assert_eq!(
            bluetooth_blocked(dir.path()),
            Some(true),
            "a hard block counts"
        );

        radio(dir.path(), "rfkill3", "bluetooth", "0", "0");
        assert_eq!(bluetooth_blocked(dir.path()), Some(false));
    }

    #[test]
    fn oem_strings_match_whole_strings() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let entry = dir.path().join("sys/firmware/dmi/entries/11-0");
        fs::create_dir_all(&entry).expect("folder");
        // Type 11, length 5, handle, count 2, then the strings.
        let mut raw = vec![11, 5, 0, 0, 2];
        raw.extend_from_slice(b"ck-observe=10\0other\0\0");
        fs::write(entry.join("raw"), raw).expect("raw");
        assert!(!oem_string_present(dir.path(), "ck-observe=1"));
        assert!(oem_string_present(dir.path(), "ck-observe=10"));
        assert!(oem_string_present(dir.path(), "other"));
    }

    #[test]
    fn a_lock_that_does_not_drop_both_ways_is_not_enforcing() {
        let both = "chain output { type filter hook output priority filter; policy drop;
 socket cgroupv2 level 1 \"cknet.slice\" accept }
chain input { type filter hook input priority filter; policy drop; }";
        assert!(lock_drops_by_default(both));
        assert!(!lock_drops_by_default(
            &both.replace("policy drop;", "policy accept;")
        ));
        assert!(!lock_drops_by_default(&both.replace(
            "input priority filter; policy drop;",
            "input priority filter;"
        )));
        assert!(!lock_drops_by_default(
            &both.replace("cknet.slice", "other.slice")
        ));
        // Two drops that are both in the input chain do not make the output chain drop.
        let output_accepts = both
            .replace(
                "output priority filter; policy drop;",
                "output priority filter; policy accept;",
            )
            .replace(
                "input priority filter; policy drop;",
                "input priority filter; policy drop; policy drop;",
            );
        assert!(!lock_drops_by_default(&output_accepts));
        assert!(!lock_drops_by_default(""));
    }

    #[test]
    fn ssid_is_read_unescaped() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let file = dir.path().join(WIFI_CONNECTION);
        fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        fs::write(&file, "[wifi]\nssid=\\sa\\\\b\\s\n").expect("file");
        assert_eq!(wifi_ssid(dir.path()).as_deref(), Some(" a\\b "));
    }
}

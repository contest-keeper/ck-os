//! Root-only actions run by systemd after the uplink verifies the outage.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use ck_agent_config::{Root, set_fallback_https, write_atomic};
use ck_agent_uplink::Uplink;
use ck_protocol::fallback::{FallbackPolicy, MAX_FALLBACK_RESOLVERS, is_public_address};
use clap::ValueEnum;
use time::OffsetDateTime;

use crate::connectivity::terse_fields;
use crate::hub_commands::{capture_for, program_output};

const SQUID: &str = "/etc/squid/ck-fallback/active.conf";
const POLKIT: &str = "/etc/polkit-1/rules.d/50-ck-fallback.rules";
const POLKIT_PENDING: &str = "/etc/polkit-1/rules.d/50-ck-fallback.pending";
const PROFILES: &str = "/etc/ck/fallback-profiles";
pub(crate) const DEADLINE: &str = "/run/ck/fallback-deadline";
const RULE: &str = r#"polkit.addRule(function(action, subject) {
    if (subject.user === "contestant" &&
        action.id === "org.freedesktop.NetworkManager.settings.modify.own") {
        return polkit.Result.YES;
    }
});
"#;

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Action {
    Open,
    Close,
    Reset,
}

pub(crate) fn supported(root: &Path) -> bool {
    root == Path::new("/")
        && fs::read_to_string("/etc/squid/squid.conf").is_ok_and(|config| {
            config
                .lines()
                .any(|line| line == "include /etc/squid/ck-fallback/*.conf")
        })
        && Path::new("/etc/polkit-1/rules.d/54-ck-network.rules").is_file()
}

pub(crate) fn run(action: Action) -> ExitCode {
    let result = match action {
        Action::Open => open(),
        Action::Close => close(true),
        Action::Reset => close(false),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("network fallback: {error}");
            ExitCode::FAILURE
        }
    }
}

fn open() -> Result<(), String> {
    let root = Root::new("/");
    // Older images and an unfinished cleanup cannot safely grant new permissions.
    if !supported(Path::new("/"))
        || Path::new(PROFILES).exists()
        || !fs::read_to_string(ck_agent_config::TRUST_MARKER).is_ok_and(|mark| mark == "verified\n")
    {
        return Err("the fallback guards are unavailable or cleanup is pending".to_owned());
    }
    let uplink = Uplink::load(Path::new("/")).map_err(|error| error.to_string())?;
    let signed = uplink
        .contest_window()
        .ok_or("fallback requires a contest deadline")?
        .end
        .as_offset_date_time();
    let request = fs::read_to_string(DEADLINE)
        .map_err(|error| format!("reading the fallback deadline: {error}"))?;
    let requested = request
        .parse::<i128>()
        .ok()
        .and_then(|ns| OffsetDateTime::from_unix_timestamp_nanos(ns).ok())
        .ok_or("invalid fallback deadline")?;
    let check_deadline = || {
        grant_allowed(signed, requested, crate::now().as_offset_date_time())
            .then_some(())
            .ok_or("the contest deadline has passed")
    };
    check_deadline()?;
    let hub = uplink
        .fallback_hub()
        .ok_or("fallback requires a signed HTTPS Hub address")?;
    let settings = uplink.settings();
    let policy = settings
        .fallback
        .as_ref()
        .filter(|policy| policy.enabled)
        .ok_or("the settings do not enable fallback")?;
    let resolvers = resolvers(policy)?;
    let before = capture_for(4, "nmcli", &["-g", "UUID", "connection", "show"])?;
    let active = capture_for(
        4,
        "nmcli",
        &["-t", "-f", "UUID,TYPE", "connection", "show", "--active"],
    )?;
    let wired = active
        .lines()
        .find_map(|line| {
            let (uuid, kind) = line.split_once(':')?;
            (kind == "802-3-ethernet").then_some(uuid)
        })
        .unwrap_or_default();
    let venue = if settings.wifi.is_some() {
        "ck-wifi"
    } else {
        wired
    };
    let saved = format!("{venue}\n{before}");
    // The marker must survive a power loss before any permissions are granted.
    write_atomic(&root, PROFILES, saved.as_bytes(), 0o600).map_err(|error| error.to_string())?;
    restrict_dns(&resolvers)?;
    let config = squid_config(&resolvers, &hub);
    write_atomic(&root, SQUID, config.as_bytes(), 0o644).map_err(|error| error.to_string())?;
    set_fallback_https(&root, true).map_err(|error| error.to_string())?;
    reload_squid(true)?;
    write_atomic(&root, POLKIT_PENDING, RULE.as_bytes(), 0o644)
        .map_err(|error| error.to_string())?;
    // The root actions take time, so recheck the user's radio and disconnect state at the grant.
    if !crate::fallback::venue_allows_grant(settings.wifi.is_some()) {
        return Err("the venue link or radio changed before opening".to_owned());
    }
    // DNS and proxy changes may straddle the deadline while the uplink is waiting for us.
    check_deadline()?;
    fs::rename(POLKIT_PENDING, POLKIT)
        .map_err(|error| format!("granting fallback permission: {error}"))
}

fn grant_allowed(signed: OffsetDateTime, requested: OffsetDateTime, now: OffsetDateTime) -> bool {
    now < signed.min(requested)
}

fn resolvers(policy: &FallbackPolicy) -> Result<Vec<IpAddr>, String> {
    if policy.resolvers.len() > MAX_FALLBACK_RESOLVERS
        || !policy.resolvers.iter().copied().all(is_public_address)
    {
        return Err("fallback requires public DNS resolvers".to_owned());
    }
    if policy.resolvers.is_empty() {
        return Ok(vec![IpAddr::from([1, 1, 1, 1]), IpAddr::from([9, 9, 9, 9])]);
    }
    Ok(policy.resolvers.clone())
}

fn squid_config(resolvers: &[IpAddr], hub: &str) -> String {
    let names = resolvers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let hub = hub
        .replace('.', "\\.")
        .replace('[', "\\[")
        .replace(']', "\\]");
    format!(
        "dns_nameservers {names}\n\
         http_port 127.0.0.1:313 name=ck_hub_fallback\n\
         acl ck_hub_fallback myportname ck_hub_fallback\n\
         acl ck_fallback_hub url_regex -i ^([a-z]+://)?{hub}/?$\n\
         http_access allow ck_hub_fallback CONNECT ck_fallback_hub\n\
         http_access deny ck_hub_fallback\n\
         acl ck_fallback_https proto HTTPS\n\
         http_access deny !CONNECT !ck_fallback_https\n"
    )
}

fn restrict_dns(resolvers: &[IpAddr]) -> Result<(), String> {
    use std::fmt::Write as _;
    // Rules are added below, so start from an empty chain: a repeat call must not stack them.
    let mut batch = String::from("flush chain inet ck_netlock fallback_dns\n");
    for (set, network, ipv4) in [
        ("fallback_dns4", "ip", true),
        ("fallback_dns6", "ip6", false),
    ] {
        let addresses = resolvers
            .iter()
            .filter(|address| address.is_ipv4() == ipv4)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(batch, "flush set inet ck_netlock {set}").expect("write to string");
        if !addresses.is_empty() {
            writeln!(batch, "add element inet ck_netlock {set} {{ {addresses} }}")
                .expect("write to string");
        }
        writeln!(batch, "add rule inet ck_netlock fallback_dns meta l4proto {{ udp, tcp }} th dport 53 socket cgroupv2 level 2 \"cknet.slice/cknet-squid.slice\" {network} daddr @{set} return")
            .expect("write to string");
    }
    batch.push_str(
        "add rule inet ck_netlock fallback_dns meta l4proto { udp, tcp } th dport 53 drop\n",
    );
    let path = "/run/ck-fallback/dns.nft";
    fs::write(path, batch).map_err(|error| error.to_string())?;
    capture_for(4, "nft", &["-f", path]).map(|_| ())
}

fn close(live: bool) -> Result<(), String> {
    // Revoke first, including if setup failed before starting Squid.
    remove(Path::new(POLKIT))?;
    remove(Path::new(POLKIT_PENDING))?;
    let saved = match fs::read_to_string(PROFILES) {
        Ok(saved) => saved,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading the fallback profile list: {error}")),
    };
    // A cut list cannot say which profiles pre-existed, so an empty one is used: only profiles the
    // contestant owns go, and the marker must still go or every later boot would fail on it.
    let (venue, profiles) = saved.split_once('\n').unwrap_or_default();
    let before: BTreeSet<&str> = profiles.lines().collect();
    if live {
        capture_for(6, "systemctl", &["try-restart", "polkit.service"])?;
        delete_live_profiles(&before)?;
    }
    delete_saved_profiles(&before)?;
    set_fallback_https(&Root::new("/"), false).map_err(|error| error.to_string())?;
    remove(Path::new(SQUID))?;
    if live {
        // A vanished venue may still be absent; NetworkManager can auto-connect when it returns.
        if !venue.is_empty() {
            let _ = capture_for(5, "nmcli", &["--wait", "4", "connection", "up", venue]);
        }
        // The temporary permission and profiles are gone, so Squid can read system DNS again.
        capture_for(
            4,
            "nft",
            &["flush", "chain", "inet", "ck_netlock", "fallback_dns"],
        )?;
        reload_squid(false)?;
    }
    remove(Path::new(PROFILES)).map(|_| ())
}

fn remove(path: &Path) -> Result<bool, String> {
    // A clean read-only root need not be writable merely to establish that no rule remains.
    if matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound) {
        return Ok(false);
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("removing {}: {error}", path.display())),
    }
}

fn delete_live_profiles(before: &BTreeSet<&str>) -> Result<(), String> {
    let profiles = capture_for(4, "nmcli", &["-g", "UUID", "connection", "show"])?;
    for uuid in profiles.lines().filter(|uuid| !before.contains(uuid)) {
        let permissions = capture_for(
            3,
            "nmcli",
            &[
                "-g",
                "connection.permissions",
                "connection",
                "show",
                "uuid",
                uuid,
            ],
        )?;
        if owns_profile(permissions.trim().replace("\\:", ":").as_str()) {
            capture_for(4, "nmcli", &["connection", "delete", "uuid", uuid])?;
        }
    }
    Ok(())
}

fn delete_saved_profiles(before: &BTreeSet<&str>) -> Result<(), String> {
    for directory in [
        "/etc/NetworkManager/system-connections",
        "/run/NetworkManager/system-connections",
    ] {
        let files = match fs::read_dir(directory) {
            Ok(files) => files,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("listing NetworkManager profiles: {error}")),
        };
        for file in files {
            let file = file.map_err(|error| error.to_string())?;
            if !file
                .file_type()
                .map_err(|error| error.to_string())?
                .is_file()
            {
                continue;
            }
            // The contestant picks the SSID, so a profile may hold invalid UTF-8: match it lossily.
            let bytes = fs::read(file.path()).map_err(|error| error.to_string())?;
            if is_fallback_profile(&String::from_utf8_lossy(&bytes), before) {
                remove(&file.path())?;
            }
        }
    }
    Ok(())
}

fn is_fallback_profile(content: &str, before: &BTreeSet<&str>) -> bool {
    let connection = content
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[connection]")
        .skip(1)
        .take_while(|line| !line.starts_with('['));
    let uuid = connection
        .clone()
        .find_map(|line| line.strip_prefix("uuid="));
    let permissions = connection.filter_map(|line| line.strip_prefix("permissions="));
    // System profiles and pre-existing contestant profiles belong to the venue.
    uuid.is_some_and(|uuid| !before.contains(uuid)) && permissions.into_iter().any(owns_profile)
}

fn owns_profile(permissions: &str) -> bool {
    permissions
        .split([';', ','])
        .any(|entry| matches!(entry.trim(), "user:contestant" | "user:contestant:"))
}

pub(crate) fn needs_cleanup() -> bool {
    Path::new(PROFILES).exists()
}

fn reload_squid(open: bool) -> Result<(), String> {
    // Verify the listener ourselves so a slow systemd reload job cannot block recovery.
    capture_for(5, "systemctl", &["reload", "--no-block", "squid.service"])?;
    for _ in 0..25 {
        let result = program_output(
            1,
            "curl",
            &[
                "--noproxy",
                "",
                "--proxy",
                ck_agent_uplink::FALLBACK_PROXY,
                "--max-time",
                "0.5",
                "--silent",
                "--output",
                "/dev/null",
                "--write-out",
                "%{http_code}",
                "http://ck-fallback.invalid/",
            ],
        );
        if result.is_ok_and(|output| {
            if open {
                output.status.success() && output.stdout == b"403"
            } else {
                output.status.code() == Some(7)
            }
        }) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err("Squid did not apply the fallback policy".to_owned())
}

pub(crate) fn access_point() -> (Option<String>, Option<String>) {
    let scan = capture_for(
        3,
        "nmcli",
        &[
            "-t",
            "-f",
            "ACTIVE,SSID,BSSID",
            "device",
            "wifi",
            "list",
            "--rescan",
            "no",
        ],
    )
    .unwrap_or_default();
    for line in scan.lines() {
        if let [active, ssid, bssid] = terse_fields(line).as_slice()
            && active == "yes"
        {
            let octets: Vec<_> = bssid.split(':').collect();
            let valid_bssid = octets.len() == 6
                && octets.iter().all(|octet| {
                    octet.len() == 2 && octet.bytes().all(|byte| byte.is_ascii_hexdigit())
                });
            return (
                Some(ssid.clone()),
                valid_bssid.then(|| ck_crypto::sha256_hex(bssid.to_ascii_lowercase().as_bytes())),
            );
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_straddles_either_deadline_cannot_grant_permissions() {
        let time_at = |seconds| OffsetDateTime::from_unix_timestamp(seconds).expect("time");
        assert!(grant_allowed(time_at(110), time_at(100), time_at(99)));
        assert!(!grant_allowed(time_at(110), time_at(100), time_at(100)));
        assert!(!grant_allowed(time_at(100), time_at(110), time_at(100)));
    }

    #[test]
    fn persistent_cleanup_selects_only_new_private_contestant_profiles() {
        let before = BTreeSet::from(["old"]);
        let profile = |uuid, permissions| {
            format!("[connection]\nuuid={uuid}\npermissions={permissions}\n[wifi]\n")
        };
        assert!(is_fallback_profile(
            &profile("new", "user:contestant:;"),
            &before
        ));
        assert!(!is_fallback_profile(
            &profile("old", "user:contestant:;"),
            &before
        ));
        assert!(!is_fallback_profile(
            &profile("new", "user:admin:;"),
            &before
        ));
        assert!(!is_fallback_profile(&profile("venue", ""), &before));
    }

    #[test]
    fn a_profile_with_invalid_utf8_is_still_recognised() {
        let bytes =
            b"[connection]\nuuid=new\npermissions=user:contestant:;\n[wifi]\nssid=\xff\xfe\n";
        let before = BTreeSet::new();
        assert!(is_fallback_profile(
            &String::from_utf8_lossy(bytes),
            &before
        ));
    }

    #[test]
    fn fallback_refuses_untrusted_resolvers_and_keeps_ipv4_and_ipv6() {
        let mut policy = FallbackPolicy {
            enabled: true,
            after_s: 120,
            resolvers: vec![],
        };
        assert!(
            squid_config(&resolvers(&policy).expect("defaults"), "hub.example:443")
                .contains("dns_nameservers 1.1.1.1 9.9.9.9")
        );
        policy.resolvers = vec!["127.0.0.1".parse().expect("address")];
        assert!(resolvers(&policy).is_err());
        policy.resolvers = vec!["2606:4700:4700::1111".parse().expect("address")];
        assert!(
            squid_config(&resolvers(&policy).expect("public"), "hub.example:443")
                .contains("dns_nameservers 2606:4700:4700::1111")
        );
    }
}

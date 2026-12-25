//! The `Boot` event: the first thing the stick says in every boot, and the protection it reports.
//!
//! Everything here is the stick's own word. A changed OS can send any value, so the Hub weighs it
//! with what it sees itself (see `ck_protocol::Protection`).
use std::fs;
use std::io::Read as _;
use std::path::Path;

use ck_agent_config::{Root, boot_usb_devices, read_trimmed};
use ck_protocol::{
    BootMode, BootReport, Event, EventKind, NetworkAlert, Protection, StickId, Timestamp,
};

use crate::Queue;

/// The boot this stick last reported, so a restart of the service inside one boot says nothing twice.
/// Beside the queue, which is the uplink's own state folder and survives a reboot.
const STATE_FILE: &str = "var/lib/ck/queue/boot.json";
/// Written by `ck-boot-marker.service` when the system stops in order: the id of the boot that stopped.
const CLEAN_MARKER: &str = "var/lib/ck/queue/clean-shutdown";
const EFIVARS: &str = "sys/firmware/efi/efivars";
const SECURE_BOOT_VAR: &str = "SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
/// Set by systemd-stub, so it exists only when the system started from a unified kernel image.
const STUB_INFO_VAR: &str = "StubInfo-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";
/// The state and marker are a boot id: far below this. A bigger file is garbage and is not read.
const SMALL_FILE: u64 = 4096;

/// What protects the running system. A field that cannot be read is `false`: the weaker claim.
pub fn protection(root: &Path) -> Protection {
    let efi = root.join("sys/firmware/efi").is_dir();
    // The first four bytes of an EFI variable are its attributes, the fifth is the value.
    let secure_boot = fs::read(root.join(EFIVARS).join(SECURE_BOOT_VAR))
        .is_ok_and(|bytes| bytes.get(4) == Some(&1));
    Protection {
        secure_boot,
        verity: root_is_verity(root),
        // shortcut: any image Secure Boot accepted that came through systemd-stub counts as ours, even
        // one signed by another key enrolled on the laptop; the Hub weighs it together with the rest.
        signed_uki: secure_boot && root.join(EFIVARS).join(STUB_INFO_VAR).exists(),
        boot_mode: if efi { BootMode::Uefi } else { BootMode::Bios },
    }
}

/// Whether the processor says it is a virtual machine's. The computer around it is then free for anything.
// shortcut: a virtual machine can be set to hide this; only a person who watches the stick start is sure.
fn is_virtual_machine(root: &Path) -> bool {
    fs::read_to_string(root.join("proc/cpuinfo")).is_ok_and(|text| {
        text.lines()
            .filter(|line| line.starts_with("flags"))
            .any(|line| line.split_whitespace().any(|flag| flag == "hypervisor"))
    })
}

/// A device-mapper device that `veritysetup` made (its uuid starts with `CRYPT-VERITY-`).
fn root_is_verity(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root.join("sys/block")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().starts_with("dm-")
            && read_trimmed(&entry.path(), "dm/uuid")
                .is_some_and(|u| u.starts_with("CRYPT-VERITY-"))
    })
}

/// A DMI value a maker really set. Empty, "Default string", "To be filled by O.E.M." and all-zero or
/// all-F ids are the same on many laptops, so they say nothing.
fn real_dmi(value: Option<String>) -> String {
    let value = value.unwrap_or_default();
    let lower = value.to_lowercase();
    // Whole values only: a serial that merely starts with "none" is a real serial.
    let filler = [
        "default string",
        "to be filled by o.e.m.",
        "not specified",
        "none",
        "unknown",
    ];
    let digits: Vec<char> = lower.chars().filter(|c| *c != '-').collect();
    // One repeated digit (all zero, all F); a mixture like "f00f" is a real id.
    let uniform =
        digits.iter().all(|c| matches!(c, '0' | 'f')) && digits.windows(2).all(|w| w[0] == w[1]);
    if lower.is_empty() || uniform || filler.contains(&lower.as_str()) {
        return String::new();
    }
    value
}

/// SHA-256 of what identifies this laptop and this stick, never sent raw. A value that cannot be
/// read counts as empty, so the result is always 64 hex digits.
///
/// The laptop is its DMI uuid and board serial: fixed by the maker, the same at every boot and on
/// battery or mains. Network cards are not part of it while those exist: a driver that registers
/// after the agent starts (slow after a cold start or a power loss), a random Wi-Fi address or a
/// dock's Ethernet port made the same laptop look new after a plain reboot. A laptop with no real
/// DMI ids falls back to its built-in cards.
pub fn fingerprint(root: &Path) -> String {
    let uuid = real_dmi(read_trimmed(root, "sys/class/dmi/id/product_uuid"));
    let board = real_dmi(read_trimmed(root, "sys/class/dmi/id/board_serial"));
    let (wifi, eth) = if uuid.is_empty() && board.is_empty() {
        (mac_of(root, true), mac_of(root, false))
    } else {
        (String::new(), String::new())
    };
    let usb = boot_usb_devices(&Root::new(root))
        .into_iter()
        .min()
        .and_then(|device| read_trimmed(root, &format!("sys/bus/usb/devices/{device}/serial")));
    let text = format!(
        "ck-fingerprint-v2\nuuid={uuid}\nboard={board}\nwifi={wifi}\neth={eth}\nusb={}\n",
        usb.unwrap_or_default(),
    );
    ck_crypto::sha256_hex(text.as_bytes())
}

/// The lowercase address of the first built-in Wi-Fi (or wired) card, by name.
fn mac_of(root: &Path, wifi: bool) -> String {
    let net = root.join("sys/class/net");
    let mut names: Vec<String> = fs::read_dir(&net)
        .map(|dir| {
            dir.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
        .iter()
        .find_map(|name| {
            let dir = net.join(name);
            let is_wifi = dir.join("wireless").exists();
            // A physical device has a `device` link; bridges, tunnels and `lo` have none.
            // A USB adapter plugged in mid-contest must not change the laptop's fingerprint.
            let usb = fs::read_link(dir.join("device"))
                .is_ok_and(|l| l.to_string_lossy().contains("/usb"));
            let physical = dir.join("device").exists() && !usb;
            (physical && is_wifi == wifi).then(|| read_trimmed(&dir, "address"))?
        })
        .unwrap_or_default()
        .to_lowercase()
}

fn small_text(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(SMALL_FILE)
        .read_to_string(&mut text)
        .ok()?;
    Some(text.trim().to_owned())
}

/// Queues the `Boot` event once per boot. `None` when this boot already reported, when the boot
/// id is unknown or when the report cannot be made valid; nothing else in the uplink depends on it.
pub fn report_boot(
    root: &Path,
    queue: &Queue,
    stick: &StickId,
    boot_id: &str,
    now: Timestamp,
) -> Option<Event> {
    if boot_id.is_empty() {
        return None;
    }
    let state = root.join(STATE_FILE);
    let last = small_text(&state)
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v["boot_id"].as_str().map(str::to_owned));
    if last.as_deref() == Some(boot_id) {
        return None;
    }
    let previous_boot_id = last.filter(|id| ck_protocol::is_valid_boot_id(id));
    let clean_shutdown = previous_boot_id.is_some()
        && small_text(&root.join(CLEAN_MARKER)).as_deref() == previous_boot_id.as_deref();
    let report = BootReport {
        image_version: read_trimmed(root, "etc/ck/image-version")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "unknown".to_owned()),
        protection: protection(root),
        fingerprint_sha256: fingerprint(root),
        previous_boot_id,
        clean_shutdown,
    };
    if !report.is_valid() {
        tracing::warn!("the boot report is not valid, so it is not sent");
        return None;
    }
    let payload = serde_json::to_value(&report).expect("a boot report always serializes");
    let event = match queue.push(stick, boot_id, EventKind::Boot, payload, now) {
        Ok(event) => event,
        Err(error) => {
            // The next start of the service tries again: nothing is saved.
            tracing::warn!("the boot report cannot be queued: {error}");
            return None;
        }
    };
    if is_virtual_machine(root) {
        let alert = NetworkAlert {
            what: "this stick runs in a virtual machine".to_owned(),
            screenshot: None,
            screenshot_at: None,
        };
        let payload = serde_json::to_value(&alert).expect("an alert always serializes");
        if let Err(error) = queue.push(stick, boot_id, EventKind::NetworkAlert, payload, now) {
            tracing::warn!("the virtual machine alert cannot be queued: {error}");
        }
    }
    // Queued before it is saved: a stop in between repeats the events, which is harmless.
    let saved = serde_json::json!({ "boot_id": boot_id }).to_string();
    if let Err(error) = crate::queue::write_atomically(&state, saved.as_bytes()) {
        // The marker stays, so the repeated report at the next start still says the same.
        tracing::warn!("the boot cannot be noted: {error}");
        return Some(event);
    }
    // The marker belongs to the boot that just ended; the next shutdown writes a new one.
    let _ = fs::remove_file(root.join(CLEAN_MARKER));
    Some(event)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use ck_protocol::StickId;
    use tempfile::TempDir;

    use super::*;

    fn put(root: &Path, relative: &str, content: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, content).expect("write");
    }

    fn stick() -> StickId {
        StickId::parse("stick-1").expect("valid id")
    }

    fn setup() -> (TempDir, Queue) {
        let dir = TempDir::new().expect("temp dir");
        fs::create_dir_all(dir.path().join("var/lib/ck/queue")).expect("queue dir");
        let queue = Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
        (dir, queue)
    }

    fn report(event: &Event) -> BootReport {
        serde_json::from_value(event.payload.clone()).expect("a boot report")
    }

    #[test]
    fn protection_reads_the_efi_variable_and_defaults_to_the_weaker_claim() {
        let dir = TempDir::new().expect("temp dir");
        assert_eq!(
            protection(dir.path()),
            Protection {
                boot_mode: BootMode::Bios,
                ..Protection::default()
            }
        );
        let var = format!("{EFIVARS}/{SECURE_BOOT_VAR}");
        put(dir.path(), &var, &[7, 0, 0, 0, 1]);
        let on = protection(dir.path());
        assert!(on.secure_boot && on.boot_mode == BootMode::Uefi && !on.signed_uki);
        put(dir.path(), &var, &[7, 0, 0, 0, 0]);
        assert!(!protection(dir.path()).secure_boot);
        // A truncated file is not a value.
        put(dir.path(), &var, &[7, 0, 0, 0]);
        assert!(!protection(dir.path()).secure_boot);
    }

    #[test]
    fn a_signed_image_needs_secure_boot_and_the_stub() {
        let dir = TempDir::new().expect("temp dir");
        put(
            dir.path(),
            &format!("{EFIVARS}/{STUB_INFO_VAR}"),
            b"xxxxsystemd-stub 257",
        );
        assert!(!protection(dir.path()).signed_uki, "no Secure Boot");
        put(
            dir.path(),
            &format!("{EFIVARS}/{SECURE_BOOT_VAR}"),
            &[7, 0, 0, 0, 1],
        );
        assert!(protection(dir.path()).signed_uki);
    }

    #[test]
    fn verity_is_a_dm_device_made_by_veritysetup() {
        let dir = TempDir::new().expect("temp dir");
        put(dir.path(), "sys/block/dm-0/dm/uuid", b"CRYPT-LUKS2-abc-x\n");
        put(
            dir.path(),
            "sys/block/sda/dm/uuid",
            b"CRYPT-VERITY-abc-ckroot\n",
        );
        assert!(!protection(dir.path()).verity, "only dm-* devices count");
        put(
            dir.path(),
            "sys/block/dm-1/dm/uuid",
            b"CRYPT-VERITY-abc-ckroot\n",
        );
        assert!(protection(dir.path()).verity);
    }

    fn real_usb(root: &Path) -> std::path::PathBuf {
        root.join("sys/devices/pci0/usb2/2-1/2-1:1.0")
    }

    #[test]
    fn the_fingerprint_is_stable_ignores_order_and_changes_with_the_laptop() {
        let dir = TempDir::new().expect("temp dir");
        let empty = fingerprint(dir.path());
        assert_eq!(empty.len(), 64, "still a digest when nothing can be read");
        put(
            dir.path(),
            "sys/class/net/wlan0/address",
            b"AA:BB:CC:00:00:01\n",
        );
        put(dir.path(), "sys/class/net/wlan0/wireless/x", b"");
        put(dir.path(), "sys/class/net/wlan0/device/x", b"");
        put(
            dir.path(),
            "sys/class/net/eno1/address",
            b"AA:BB:CC:00:00:02\n",
        );
        put(dir.path(), "sys/class/net/eno1/device/x", b"");
        // A USB adapter that sorts first must not count either.
        // As on a real machine: the interface is a link into the USB tree, and `device` a short relative link.
        let real = real_usb(dir.path());
        fs::create_dir_all(real.join("net/aenx0")).expect("usb tree");
        fs::write(real.join("net/aenx0/address"), b"AA:BB:CC:00:00:07\n").expect("address");
        std::os::unix::fs::symlink("../../../2-1:1.0", real.join("net/aenx0/device"))
            .expect("device link");
        std::os::unix::fs::symlink(
            real.join("net/aenx0"),
            dir.path().join("sys/class/net/aenx0"),
        )
        .expect("class link");
        // A bridge has no `device`: it must not count.
        put(
            dir.path(),
            "sys/class/net/br0/address",
            b"AA:BB:CC:00:00:03\n",
        );
        let first = fingerprint(dir.path());
        assert_eq!(first, fingerprint(dir.path()));
        assert_ne!(first, empty);
        put(
            dir.path(),
            "sys/class/net/br0/address",
            b"AA:BB:CC:00:00:09\n",
        );
        assert_eq!(
            first,
            fingerprint(dir.path()),
            "a virtual device changes nothing"
        );
        put(dir.path(), "sys/class/dmi/id/product_uuid", b"BBBB\n");
        assert_ne!(first, fingerprint(dir.path()));
        // The raw values never appear.
        assert!(!first.contains("AA:BB"));
    }

    #[test]
    fn a_reboot_that_changes_the_network_cards_keeps_the_fingerprint() {
        let dir = TempDir::new().expect("temp dir");
        put(dir.path(), "sys/class/dmi/id/product_uuid", b"AAAA-1\n");
        put(
            dir.path(),
            "sys/class/dmi/id/board_serial",
            b"Default string\n",
        );
        let before = fingerprint(dir.path());
        // After the reboot the Wi-Fi driver is late (or has a random address) and a dock appeared.
        put(
            dir.path(),
            "sys/class/net/wlan0/address",
            b"AA:BB:CC:00:00:01\n",
        );
        put(dir.path(), "sys/class/net/wlan0/wireless/x", b"");
        put(dir.path(), "sys/class/net/wlan0/device/x", b"");
        put(
            dir.path(),
            "sys/class/net/enx1/address",
            b"AA:BB:CC:00:00:05\n",
        );
        put(dir.path(), "sys/class/net/enx1/device/x", b"");
        assert_eq!(before, fingerprint(dir.path()));
        // Another laptop has another id.
        put(dir.path(), "sys/class/dmi/id/product_uuid", b"BBBB-2\n");
        assert_ne!(before, fingerprint(dir.path()));
    }

    #[test]
    fn a_laptop_with_placeholder_ids_is_told_apart_by_its_cards() {
        let dir = TempDir::new().expect("temp dir");
        put(
            dir.path(),
            "sys/class/dmi/id/product_uuid",
            b"00000000-0000-0000-0000-000000000000\n",
        );
        put(
            dir.path(),
            "sys/class/dmi/id/board_serial",
            b"To Be Filled By O.E.M.\n",
        );
        put(
            dir.path(),
            "sys/class/net/eno1/address",
            b"AA:BB:CC:00:00:02\n",
        );
        put(dir.path(), "sys/class/net/eno1/device/x", b"");
        let first = fingerprint(dir.path());
        put(
            dir.path(),
            "sys/class/net/eno1/address",
            b"AA:BB:CC:00:00:03\n",
        );
        assert_ne!(first, fingerprint(dir.path()));
    }

    #[test]
    fn only_whole_placeholders_are_ignored() {
        for placeholder in [
            "",
            "None",
            "Default string",
            "00000000-0000-0000-0000-000000000000",
            "FFFF",
        ] {
            assert_eq!(real_dmi(Some(placeholder.to_owned())), "", "{placeholder}");
        }
        for real in ["F00F", "0FF0", "NONE12345"] {
            assert_eq!(real_dmi(Some(real.to_owned())), real);
        }
    }

    #[test]
    fn the_first_boot_has_no_previous_boot_and_is_not_clean() {
        let (dir, queue) = setup();
        let event = report_boot(
            dir.path(),
            &queue,
            &stick(),
            "boot-a",
            Timestamp::from(time::OffsetDateTime::now_utc()),
        )
        .expect("reported");
        assert_eq!((event.kind, event.seq), (EventKind::Boot, 1));
        let sent = report(&event);
        assert_eq!((sent.previous_boot_id, sent.clean_shutdown), (None, false));
        assert_eq!(sent.image_version, "unknown");
    }

    #[test]
    fn a_restart_in_the_same_boot_says_nothing_twice() {
        let (dir, queue) = setup();
        let now = Timestamp::from(time::OffsetDateTime::now_utc());
        assert!(report_boot(dir.path(), &queue, &stick(), "boot-a", now).is_some());
        assert!(report_boot(dir.path(), &queue, &stick(), "boot-a", now).is_none());
        assert_eq!(queue.pending().expect("pending").len(), 1);
    }

    #[test]
    fn a_virtual_machine_is_told_once_a_boot_and_a_real_computer_never() {
        let (dir, queue) = setup();
        let now = Timestamp::from(time::OffsetDateTime::now_utc());
        // A name that only mentions it is not the processor's flag.
        let real = b"model name\t: hypervisor\nflags\t\t: fpu vme sse2\n";
        put(dir.path(), "proc/cpuinfo", real);
        report_boot(dir.path(), &queue, &stick(), "boot-a", now).expect("first");
        assert_eq!(queue.pending().expect("pending").len(), 1);
        put(
            dir.path(),
            "proc/cpuinfo",
            b"flags\t\t: fpu hypervisor sse2\n",
        );
        report_boot(dir.path(), &queue, &stick(), "boot-b", now).expect("second");
        report_boot(dir.path(), &queue, &stick(), "boot-b", now);
        let pending = queue.pending().expect("pending");
        let kinds: Vec<EventKind> = pending.iter().map(|(_, event)| event.kind).collect();
        assert_eq!(
            kinds,
            [EventKind::Boot, EventKind::Boot, EventKind::NetworkAlert]
        );
        let alert: NetworkAlert =
            serde_json::from_value(pending[2].1.payload.clone()).expect("an alert");
        assert!(alert.what.contains("virtual machine"));
        // The Hub drops an alert of more than 80 characters.
        assert!(alert.what.len() <= 80);
    }

    #[test]
    fn the_marker_makes_the_shutdown_clean_only_for_the_previous_boot() {
        let (dir, queue) = setup();
        let now = Timestamp::from(time::OffsetDateTime::now_utc());
        report_boot(dir.path(), &queue, &stick(), "boot-a", now).expect("first");
        // No marker: the previous boot did not stop in order.
        let second = report_boot(dir.path(), &queue, &stick(), "boot-b", now).expect("second");
        assert_eq!(report(&second).previous_boot_id.as_deref(), Some("boot-a"));
        assert!(!report(&second).clean_shutdown);
        // A marker of an older boot is stale.
        put(dir.path(), CLEAN_MARKER, b"boot-a\n");
        let third = report_boot(dir.path(), &queue, &stick(), "boot-c", now).expect("third");
        assert!(!report(&third).clean_shutdown, "boot-b never wrote one");
        // The marker of the previous boot counts, and is used up.
        put(dir.path(), CLEAN_MARKER, b"boot-c\n");
        let fourth = report_boot(dir.path(), &queue, &stick(), "boot-d", now).expect("fourth");
        assert!(report(&fourth).clean_shutdown);
        assert!(!dir.path().join(CLEAN_MARKER).exists());
    }

    #[test]
    fn a_damaged_state_file_gives_no_previous_boot() {
        let (dir, queue) = setup();
        let now = Timestamp::from(time::OffsetDateTime::now_utc());
        for bad in [
            &b"not json"[..],
            b"{\"boot_id\":\"a b/../c\"}",
            &[b'x'; 10_000],
        ] {
            put(dir.path(), STATE_FILE, bad);
            put(dir.path(), CLEAN_MARKER, b"a b/../c");
            let event = report_boot(dir.path(), &queue, &stick(), "boot-z", now).expect("reported");
            assert_eq!(report(&event).previous_boot_id, None);
            assert!(!report(&event).clean_shutdown);
        }
    }

    #[test]
    fn nothing_is_sent_without_a_boot_id() {
        let (dir, queue) = setup();
        assert!(
            report_boot(
                dir.path(),
                &queue,
                &stick(),
                "",
                Timestamp::from(time::OffsetDateTime::now_utc())
            )
            .is_none()
        );
        assert_eq!(queue.pending().expect("pending").len(), 0);
    }
}

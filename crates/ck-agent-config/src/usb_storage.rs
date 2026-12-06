//! The `block_usb_storage` setting: USB mass-storage devices other than the stick itself are switched off.
//!
//! The stick boots from USB, so the `usb-storage` driver cannot be kept out of the system. Instead a udev
//! rule de-authorises every mass-storage interface (class 08, and class 06 so a phone in PTP mode cannot move files either) except those of the USB device the root
//! filesystem lives on. The rule file is written from the signed settings only and is gone again when
//! the setting is off.
use std::fmt::Write as _;
use std::fs;

use crate::root::Root;

/// Exists while the settings ask for USB mass storage to be blocked. The self-test reads it back.
pub const BLOCK_USB_STORAGE: &str = "/etc/ck/block-usb-storage";
/// Under `/run`, so a rule never outlives the boot it was made for: udev's first run at the next boot cannot
/// switch off the stick's own disk before the agent has worked out which device that is.
pub(crate) const RULES: &str = "/run/udev/rules.d/60-ck-block-usb-storage.rules";

/// Mount points checked in order when `/` itself sits on an `overlay` (`0:XX`) or virtual device
/// with no direct USB parent. `/media/ck-ro` is the booted root partition moved aside by initramfs
/// (and dm-verity verified when enabled), so checking it first and stopping at the first match
/// prevents a separate USB device mounted by label (e.g. `EFI`) from joining the allowlist.
const FALLBACK_MOUNTS: [&str; 4] = ["/media/ck-ro", "/state", "/ck-config", "/boot/efi"];

/// The USB devices (such as `1-2`) that the system's boot partitions sit behind, read from the
/// kernel's links in `/sys`. Empty when the boot disk is not on USB (a virtual disk).
pub fn boot_usb_devices(root: &Root) -> Vec<String> {
    let Ok(mounts) = fs::read_to_string(root.path("/proc/self/mountinfo")) else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    collect_usb_for_mount(root, &mounts, "/", &mut devices);
    if devices.is_empty() {
        for mount in FALLBACK_MOUNTS {
            collect_usb_for_mount(root, &mounts, mount, &mut devices);
            if !devices.is_empty() {
                break;
            }
        }
    }
    devices
}

fn collect_usb_for_mount(root: &Root, mounts: &str, wanted: &str, out: &mut Vec<String>) {
    for device in mount_device_numbers(mounts, wanted) {
        collect_usb_for_block_device(root, &device, out);
    }
}

fn mount_device_numbers(mounts: &str, wanted: &str) -> Vec<String> {
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (device, mount_point) = (fields.nth(2)?, fields.nth(1)?);
            (mount_point == wanted).then(|| device.to_owned())
        })
        .collect()
}

fn collect_usb_for_block_device(root: &Root, device: &str, out: &mut Vec<String>) {
    if let Ok(link) = fs::read_link(root.path(&format!("/sys/dev/block/{device}"))) {
        push_usb_devices_from_path(&link.to_string_lossy(), out);
    }
    // Stacked devices such as `dm-0` (dm-verity) point into `devices/virtual/block/dm-0` and
    // expose their backing partitions under `slaves/`.
    if let Ok(slaves) = fs::read_dir(root.path(&format!("/sys/dev/block/{device}/slaves"))) {
        for entry in slaves.flatten() {
            if let Ok(link) = fs::read_link(entry.path()) {
                push_usb_devices_from_path(&link.to_string_lossy(), out);
            }
            let slave_name = entry.file_name();
            if let Ok(link) = fs::read_link(root.path(&format!(
                "/sys/class/block/{}",
                slave_name.to_string_lossy()
            ))) {
                push_usb_devices_from_path(&link.to_string_lossy(), out);
            }
        }
    }
}

fn push_usb_devices_from_path(path: &str, out: &mut Vec<String>) {
    for part in path.split('/') {
        if is_usb_device_name(part) && !out.iter().any(|seen| seen == part) {
            out.push(part.to_owned());
        }
    }
}

/// `1-2`, `3-1.4`: a bus number, a dash and a port path. Nothing else is ever put into a rule.
fn is_usb_device_name(name: &str) -> bool {
    let Some((bus, ports)) = name.split_once('-') else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits(bus) && ports.split('.').all(digits)
}

/// The udev rules for the devices to keep. Interfaces of the stick itself are left alone; any other
/// mass-storage interface is de-authorised when it appears.
pub(crate) fn rules(keep: &[String]) -> String {
    let mut text = String::from("# Written at boot by ck-agent from the admin tool settings\n");
    let storage = r#"ACTION=="add", SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_interface", ATTR{bInterfaceClass}=="06|08""#;
    for device in keep.iter().filter(|name| is_usb_device_name(name)) {
        let _ = writeln!(
            text,
            "{storage}, KERNEL==\"{device}:*\", GOTO=\"ck_usb_storage_end\""
        );
    }
    let _ = writeln!(text, "{storage}, ATTR{{authorized}}=\"0\"");
    text.push_str("LABEL=\"ck_usb_storage_end\"\n");
    text
}

/// Whether every mass-storage interface that is not the stick's own is switched off, from the kernel's own
/// files. `None` when there is none to judge; an interface that cannot be read counts as not blocked.
pub fn usb_storage_blocked(root: &Root) -> Option<bool> {
    let keep = boot_usb_devices(root);
    let entries = fs::read_dir(root.path("/sys/bus/usb/devices")).ok()?;
    let (mut found, mut all_blocked) = (false, true);
    for entry in entries {
        // What cannot be read is not shown to be harmless.
        let Ok(entry) = entry else {
            (found, all_blocked) = (true, false);
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((device, _)) = name.split_once(':') else {
            continue;
        };
        let Ok(class) = fs::read_to_string(entry.path().join("bInterfaceClass")) else {
            (found, all_blocked) = (true, false);
            continue;
        };
        if !matches!(class.trim(), "06" | "08") || keep.iter().any(|kept| kept == device) {
            continue;
        }
        found = true;
        let authorized = fs::read_to_string(entry.path().join("authorized")).unwrap_or_default();
        if authorized.trim() != "0" {
            all_blocked = false;
        }
    }
    found.then_some(all_blocked)
}

#[cfg(test)]
mod tests {
    use super::rules;

    #[test]
    fn the_rule_switches_off_mass_storage_and_still_image_interfaces() {
        let text = rules(&["1-2".to_owned()]);
        // Class 0xff (MTP, but also network dongles) is left alone: blocking it would cut off Ethernet.
        let blocking: Vec<&str> = text.lines().filter(|l| l.contains("authorized")).collect();
        assert_eq!(blocking.len(), 1, "{text}");
        assert!(
            blocking[0].contains(r#"ATTR{bInterfaceClass}=="06|08""#),
            "{text}"
        );
        assert!(
            text.contains(r#"KERNEL=="1-2:*", GOTO="ck_usb_storage_end""#),
            "{text}"
        );
    }
}

//! The device inventory the stick reports to the Hub (W10 10.3): what the booted OS sees in `/sys`,
//! with serials and MACs hashed, and whether the configured USB storage and Bluetooth controls hold.
//!
//! It only observes. Nothing here blocks or allows a device: that is `ck-agent-config`'s job.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use ck_agent_config::{Root, boot_usb_devices, usb_storage_blocked};
use ck_agent_uplink::Queue;
use ck_protocol::{
    Device, DeviceReport, DeviceTrigger, EventKind, MAX_DEVICE_TEXT_LENGTH, MAX_DEVICES, StickId,
    devices_sha256,
};

use crate::now;

/// How often the inventory is read again. An udev watcher would react at once; this is simpler.
// shortcut: a change is seen up to 60 s late and an add-then-remove inside that time is missed; upgrade
// to a udev monitor if the Hub's history needs every plug event.
const SCAN_EVERY: Duration = Duration::from_secs(60);
/// A device that plugs and unplugs in a loop would queue a report a minute; changes are reported at most this often.
const CHANGE_EVERY: Duration = Duration::from_secs(300);

pub struct Inventory {
    pub devices: Vec<Device>,
    pub policy_in_force: bool,
    /// The configured controls that are not applied, for the self-test's `devices.policy` row.
    pub unapplied: Vec<&'static str>,
}

fn sysfs(root: &Path, folder: &str) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = fs::read_dir(root.join(folder))
        .map(|dir| dir.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    found.sort();
    found
}

fn text(folder: &Path, file: &str) -> Option<String> {
    let value = fs::read_to_string(folder.join(file)).ok()?;
    Some(value.trim().to_owned()).filter(|value| !value.is_empty())
}

/// `0x8086` and `8086` both give `8086`.
fn hex_id(folder: &Path, file: &str) -> Option<String> {
    let value = text(folder, file)?;
    Some(value.trim_start_matches("0x").to_lowercase())
}

fn pair(vendor: Option<String>, product: Option<String>) -> Option<String> {
    Some(format!("{}:{}", vendor?, product?))
}

fn usb_class(code: &str) -> String {
    match code {
        "01" => "audio",
        "03" => "hid",
        "06" | "08" => "storage",
        "09" => "hub",
        "0e" => "video",
        "02" | "0a" | "e0" => "network",
        other => return format!("class-{other}"),
    }
    .to_owned()
}

/// The kernel's `removable` of a USB device: `fixed` is a port wired inside the computer.
fn usb_internal(device: &Path) -> Option<bool> {
    match text(device, "removable").as_deref() {
        Some("fixed") => Some(true),
        Some("removable") => Some(false),
        _ => None,
    }
}

/// The real place of a device in `/sys/devices`: class links like `/sys/block/sda/device` are short
/// relative links that do not name the bus.
fn real_path(path: &Path) -> String {
    fs::canonicalize(path)
        .map(|real| real.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A device behind a USB device is as built in as that device; any other is part of the computer,
/// except a virtual one, which a program can create and which so stays unknown.
fn internal_at(root: &Path, path: &Path) -> Option<bool> {
    let real = fs::canonicalize(path).ok()?;
    let sys = fs::canonicalize(root.join("sys")).ok()?;
    for folder in real
        .ancestors()
        .take_while(|folder| folder.starts_with(&sys))
    {
        if folder.join("idVendor").exists() {
            return usb_internal(folder);
        }
    }
    (!real.starts_with(sys.join("devices/virtual"))).then_some(true)
}

/// Whether an input has a digit, letter, Enter or Space key (codes 2 to 57). The last word of
/// `capabilities/key` holds codes 0 to 63. A missing or unreadable file counts as typing.
fn types_text(input: &Path) -> bool {
    const TYPING: u64 = ((1 << 58) - 1) & !0b11;
    let word = text(input, "capabilities/key")
        .and_then(|keys| keys.split_whitespace().last().map(str::to_owned))
        .and_then(|last| u64::from_str_radix(&last, 16).ok());
    word.is_none_or(|word| word & TYPING != 0)
}

/// Where the key of the serial and MAC hashes lives. It is made once and kept on `CKSTATE`: the stick
/// secret changes every boot, so it cannot key a hash the Hub compares from one boot to the next.
const HASH_KEY: &str = "var/lib/ck/device-hash.key";
const HASH_DOMAIN: &[u8] = b"ck-device-hash-v1:";

/// The stored key, made on the first call. A second caller at the same time gets the same key.
fn hash_key(root: &Path) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = root.join(HASH_KEY);
    let read = || {
        let key = fs::read_to_string(&path).ok()?;
        (key.trim().len() >= 32).then(|| key.trim().to_owned())
    };
    if let Some(key) = read() {
        return Some(key);
    }
    let made = || -> std::io::Result<()> {
        fs::create_dir_all(path.parent().expect("a key file has a folder"))?;
        let temp = path.with_extension(format!("tmp{}", std::process::id()));
        let _ = fs::remove_file(&temp);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        std::io::Write::write_all(
            &mut file,
            ck_crypto::generate_stick_token().expose().as_bytes(),
        )?;
        file.sync_all()?;
        // A key that exists but is cut short is not a key: clear it so the link can take its place.
        if read().is_none() {
            let _ = fs::remove_file(&path);
        }
        // A link does not replace a key a racing caller just made; the loser reads the winner's.
        let linked = fs::hard_link(&temp, &path);
        let _ = fs::remove_file(&temp);
        match linked {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    };
    if let Err(error) = made() {
        tracing::warn!("the device hash key cannot be made, serials are left out: {error}");
    }
    read()
}

struct Collector<'a> {
    stick: &'a StickId,
    key: Option<String>,
    devices: Vec<Device>,
}

impl Collector<'_> {
    fn add(
        &mut self,
        (bus, class): (&str, &str),
        vendor_product: Option<String>,
        name: Option<String>,
        serial: Option<String>,
        (allowed, blocked): (bool, bool),
        (boot, internal): (Option<bool>, Option<bool>),
    ) {
        let name = name.map(|name| {
            name.chars()
                .filter(|c| !c.is_control())
                .take(MAX_DEVICE_TEXT_LENGTH)
                .collect::<String>()
        });
        let mut device = Device {
            bus: bus.to_owned(),
            class: class.to_owned(),
            vendor_product,
            name: name.filter(|name| !name.is_empty()),
            // Keyed with a secret that never leaves the stick, so the same stick is recognised and nobody
            // can guess a serial or MAC from the hash. Without the key the serial is left out.
            serial_sha256: serial.zip(self.key.as_deref()).map(|(serial, key)| {
                ck_crypto::sign_tagged(
                    HASH_DOMAIN,
                    key.as_bytes(),
                    format!("{}:{serial}", self.stick).as_bytes(),
                )
            }),
            allowed,
            blocked,
            boot,
            internal,
        };
        let valid = |device: &Device| {
            DeviceReport {
                trigger: DeviceTrigger::Boot,
                policy_in_force: true,
                devices: vec![device.clone()],
            }
            .is_valid()
        };
        if !valid(&device) {
            // A strange name or ID must not cost the whole report.
            device.name = None;
            device.vendor_product = None;
        }
        if valid(&device) {
            self.devices.push(device);
        }
    }
}

#[allow(clippy::too_many_lines)] // One short pass per kind of device.
/// Reads the inventory and the state of the two configured controls from the kernel's own files.
pub fn collect(root: &Path, stick: &StickId) -> Inventory {
    let mut found = Collector {
        stick,
        key: hash_key(root),
        devices: Vec::new(),
    };
    let usb_requested = root.join("etc/ck/block-usb-storage").exists();
    let bluetooth_requested = root.join("etc/ck/block-bluetooth").exists();
    let boot_usb = boot_usb_devices(&Root::new(root));

    for device in sysfs(root, "sys/bus/usb/devices") {
        let name = device.file_name().unwrap_or_default().to_string_lossy();
        if name.contains(':') || !device.join("idVendor").exists() {
            continue;
        }
        // The interfaces are the `<device>:<config>.<n>` entries beside it.
        let interfaces: Vec<_> = sysfs(root, "sys/bus/usb/devices")
            .into_iter()
            .filter(|path| {
                path.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{name}:")))
            })
            .collect();
        let storage: Vec<_> = interfaces
            .iter()
            .filter(|path| matches!(text(path, "bInterfaceClass").as_deref(), Some("06" | "08")))
            .collect();
        let code = text(&device, "bDeviceClass")
            .filter(|code| code != "00")
            .or_else(|| {
                interfaces
                    .first()
                    .and_then(|path| text(path, "bInterfaceClass"))
            })
            .unwrap_or_else(|| "00".to_owned());
        let class = if storage.is_empty() {
            usb_class(&code)
        } else {
            "storage".to_owned()
        };
        let state = if storage.is_empty() || !usb_requested || boot_usb.iter().any(|b| **b == *name)
        {
            (true, false)
        } else {
            (
                false,
                storage
                    .iter()
                    .all(|path| text(path, "authorized").as_deref() == Some("0")),
            )
        };
        // `boot_usb` also names a hub the stick sits behind, so only storage is the stick.
        let boot = (class == "storage" && boot_usb.iter().any(|b| **b == *name)).then_some(true);
        found.add(
            ("usb", &class),
            pair(text(&device, "idVendor"), text(&device, "idProduct")),
            text(&device, "product"),
            text(&device, "serial"),
            state,
            (boot, usb_internal(&device)),
        );
    }

    for device in sysfs(root, "sys/bus/pci/devices") {
        let class = hex_id(&device, "class").unwrap_or_default();
        found.add(
            ("pci", class.get(..4).unwrap_or("unknown")),
            pair(hex_id(&device, "vendor"), hex_id(&device, "device")),
            None,
            None,
            (true, false),
            (None, None),
        );
    }

    for device in sysfs(root, "sys/bus/thunderbolt/devices") {
        if device.join("device_name").exists() {
            found.add(
                ("thunderbolt", "device"),
                pair(hex_id(&device, "vendor"), hex_id(&device, "device")),
                text(&device, "device_name"),
                text(&device, "unique_id"),
                (true, false),
                (None, None),
            );
        }
    }

    for disk in sysfs(root, "sys/block") {
        // Virtual disks (loop, zram, dm) have no `device` link. A USB disk is the USB device above.
        if !disk.join("device").exists() {
            continue;
        }
        let link = real_path(&disk.join("device"));
        let bus = if link.contains("/usb") {
            continue;
        } else if link.contains("nvme") {
            "nvme"
        } else if link.contains("mmc") {
            "mmc"
        } else {
            "scsi"
        };
        let device = disk.join("device");
        found.add(
            (bus, "disk"),
            None,
            text(&device, "model").or_else(|| text(&device, "name")),
            text(&device, "serial"),
            (true, false),
            (None, internal_at(root, &device)),
        );
    }

    for card in sysfs(root, "sys/class/net") {
        if !card.join("device").exists() {
            continue;
        }
        let usb = real_path(&card.join("device")).contains("/usb");
        let name = card.file_name().map(|n| n.to_string_lossy().into_owned());
        let class = if card.join("wireless").exists() {
            "wifi"
        } else if name.as_deref().is_some_and(|n| n.starts_with("ww")) {
            "wwan"
        } else {
            "ethernet"
        };
        found.add(
            (if usb { "usb" } else { "pci" }, class),
            None,
            name,
            text(&card, "address").map(|mac| mac.to_lowercase()),
            (true, false),
            (None, internal_at(root, &card.join("device"))),
        );
    }

    // Adapters only: the peers are already in the heartbeat's connectivity.
    let mut bluetooth_blocked = None;
    for radio in sysfs(root, "sys/class/rfkill") {
        if text(&radio, "type").as_deref() != Some("bluetooth") {
            continue;
        }
        let on = |file: &str| text(&radio, file).as_deref() == Some("1");
        let blocked = on("soft") || on("hard");
        *bluetooth_blocked.get_or_insert(true) &= blocked;
        found.add(
            ("bluetooth", "adapter"),
            None,
            text(&radio, "name"),
            None,
            // The Hub flags a device whose allowed and blocked are the same, so a radio the user switched
            // off while no block is asked for is still reported as not blocked.
            (!bluetooth_requested, bluetooth_requested && blocked),
            (None, internal_at(root, &radio)),
        );
    }

    for input in sysfs(root, "sys/class/input") {
        let Some(name) = text(&input, "name") else {
            continue;
        };
        let bustype = text(&input, "id/bustype");
        let bus = match bustype.as_deref() {
            Some("0003") => "usb",
            Some("0011") => "ps2",
            Some("0018") => "i2c",
            Some("0005") => "bluetooth",
            _ => "other",
        };
        // A Bluetooth peer sits below the built-in radio but is not part of the computer; a virtual
        // (`0006`) keyboard can be made by a program, so it is never called built in.
        let internal = match bustype.as_deref() {
            Some("0005") => Some(false),
            Some("0006") => None,
            // Some laptop hotkey drivers (hp-wmi) register a host-bus input with no parent, so it sits
            // in `devices/virtual` like a program's. One that cannot type cannot be a hidden keyboard.
            Some("0019") if !types_text(&input) => internal_at(root, &input).or(Some(true)),
            _ => internal_at(root, &input),
        };
        found.add(
            (bus, "input"),
            pair(hex_id(&input, "id/vendor"), hex_id(&input, "id/product")),
            Some(name),
            None,
            (true, false),
            (None, internal),
        );
    }

    for connector in sysfs(root, "sys/class/drm") {
        if text(&connector, "status").as_deref() == Some("connected") {
            let name = connector
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            // The connector type says it: a laptop panel is eDP, LVDS or DSI, a monitor is HDMI, DP, VGA...
            let panel = name.as_deref().is_some_and(|name| {
                name.split('-')
                    .any(|part| matches!(part, "eDP" | "LVDS" | "DSI"))
            });
            found.add(
                ("drm", "display"),
                None,
                name,
                None,
                (true, false),
                (None, Some(panel)),
            );
        }
    }

    let mut devices = found.devices;
    // Sorted before the cut, so the same machine always sends the same 128 and the same digest.
    // shortcut: a machine with more than 128 devices loses the last ones; raise the protocol limit if one exists.
    // The devices the controls act on come first: PCI functions and input nodes are cut before them.
    let rank = |d: &Device| !matches!(d.bus.as_str(), "usb" | "thunderbolt" | "bluetooth");
    devices.sort_by(|a, b| {
        (
            rank(a),
            &a.bus,
            &a.class,
            &a.vendor_product,
            &a.name,
            &a.serial_sha256,
        )
            .cmp(&(
                rank(b),
                &b.bus,
                &b.class,
                &b.vendor_product,
                &b.name,
                &b.serial_sha256,
            ))
    });
    devices.truncate(MAX_DEVICES);
    let usb_ok = !usb_requested || usb_storage_blocked(&Root::new(root)) != Some(false);
    let bluetooth_ok = !bluetooth_requested || bluetooth_blocked != Some(false);
    let unapplied = [(usb_ok, "USB storage"), (bluetooth_ok, "Bluetooth")]
        .into_iter()
        .filter_map(|(ok, name)| (!ok).then_some(name))
        .collect();
    Inventory {
        devices,
        policy_in_force: usb_ok && bluetooth_ok,
        unapplied,
    }
}

/// Queues a `devices` event for `inventory`; a failure is logged.
pub fn report(
    queue: &Queue,
    identity: (&StickId, &str),
    inventory: Inventory,
    trigger: DeviceTrigger,
) -> bool {
    let queued = try_report(queue, identity, inventory, trigger);
    if let Err(error) = &queued {
        tracing::warn!("the device report cannot be queued: {error}");
    }
    queued.is_ok()
}

fn try_report(
    queue: &Queue,
    (stick, boot): (&StickId, &str),
    inventory: Inventory,
    trigger: DeviceTrigger,
) -> Result<(), ck_agent_uplink::Error> {
    let report = DeviceReport {
        trigger,
        policy_in_force: inventory.policy_in_force,
        devices: inventory.devices,
    };
    let payload = serde_json::to_value(report).expect("a device report always serializes");
    queue
        .push(stick, boot, EventKind::Devices, payload, now())
        .map(|_| ())
}

/// Reads the inventory about once a minute and queues a report when it changed, and at the first look.
#[derive(Default)]
pub struct Reporter {
    last_scan: Option<Instant>,
    /// What the Hub was last sent: the digest and whether the controls were in force.
    reported: Option<(String, bool)>,
    last_change: Option<Instant>,
    /// The last report failed to queue: said once, not every minute.
    failing: bool,
}

impl Reporter {
    /// The digest to put in the heartbeat: that of the last report the queue took, so the Hub never
    /// sees a digest it has no event for.
    pub fn round(
        &mut self,
        root: &Path,
        queue: &Queue,
        identity: (&StickId, &str),
    ) -> Option<String> {
        if self.last_scan.is_some_and(|at| at.elapsed() < SCAN_EVERY) {
            return self.digest();
        }
        self.last_scan = Some(Instant::now());
        let inventory = collect(root, identity.0);
        let digest = devices_sha256(&inventory.devices);
        let now = (digest, inventory.policy_in_force);
        let trigger = match &self.reported {
            None => Some(DeviceTrigger::Boot),
            // The controls going out of force is never held back: only a flapping device is.
            Some(old) if *old != now => (old.1 != now.1
                || self
                    .last_change
                    .is_none_or(|at| at.elapsed() >= CHANGE_EVERY))
            .then_some(DeviceTrigger::Change),
            Some(_) => None,
        };
        if let Some(trigger) = trigger {
            match try_report(queue, identity, inventory, trigger) {
                Ok(()) => {
                    self.failing = false;
                    self.reported = Some(now);
                    if trigger == DeviceTrigger::Change {
                        self.last_change = Some(Instant::now());
                    }
                }
                Err(error) if !self.failing => {
                    self.failing = true;
                    tracing::warn!("the device report cannot be queued, trying again: {error}");
                }
                Err(_) => {}
            }
        }
        self.digest()
    }

    fn digest(&self) -> Option<String> {
        self.reported.as_ref().map(|(digest, _)| digest.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn put(root: &Path, file: &str, value: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::write(path, value).expect("file");
    }

    fn stick() -> StickId {
        StickId::parse("stick-1").expect("stick")
    }

    /// A boot stick `1-1`, a second USB disk `1-2`, a keyboard, a NIC with a MAC and a Bluetooth radio.
    fn machine(usb_blocking: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("root");
        let root = dir.path();
        for (name, serial, class) in [("1-1", "BOOTSERIAL", "08"), ("1-2", "OTHERSERIAL", "08")] {
            let base = format!("sys/bus/usb/devices/{name}");
            put(root, &format!("{base}/idVendor"), "0781");
            put(root, &format!("{base}/idProduct"), "5581");
            put(root, &format!("{base}/product"), "Ultra\u{7}Drive");
            put(root, &format!("{base}/serial"), serial);
            put(root, &format!("{base}:1.0/bInterfaceClass"), class);
            put(
                root,
                &format!("{base}:1.0/authorized"),
                if name == "1-2" && usb_blocking {
                    "0"
                } else {
                    "1"
                },
            );
        }
        put(root, "sys/bus/usb/devices/1-3/idVendor", "046d");
        put(root, "sys/bus/usb/devices/1-3/idProduct", "c31c");
        put(root, "sys/bus/usb/devices/1-3/product", "Keyboard");
        put(root, "sys/bus/usb/devices/1-3:1.0/bInterfaceClass", "03");
        put(root, "sys/class/net/eth0/address", "AA:BB:CC:DD:EE:FF");
        fs::create_dir_all(root.join("sys/devices/pci0000:00/0000:00:1f.6")).expect("pci");
        symlink(
            root.join("sys/devices/pci0000:00/0000:00:1f.6"),
            root.join("sys/class/net/eth0/device"),
        )
        .expect("link");
        put(root, "sys/class/rfkill/rfkill0/type", "bluetooth");
        put(root, "sys/class/rfkill/rfkill0/name", "hci0");
        put(root, "sys/class/rfkill/rfkill0/soft", "0");
        put(root, "sys/class/rfkill/rfkill0/hard", "0");
        put(root, "sys/bus/pci/devices/0000:00:1f.6/vendor", "0x8086");
        put(root, "sys/bus/pci/devices/0000:00:1f.6/device", "0x15fa");
        put(root, "sys/bus/pci/devices/0000:00:1f.6/class", "0x020000");
        // The root filesystem lives on the stick `1-1`.
        put(
            root,
            "proc/self/mountinfo",
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n",
        );
        fs::create_dir_all(root.join("sys/dev/block")).expect("block");
        symlink(
            "../../devices/pci0000:00/usb1/1-1/1-1:1.0/host0/block/sda/sda1",
            root.join("sys/dev/block/8:1"),
        )
        .expect("link");
        if usb_blocking {
            put(root, "etc/ck/block-usb-storage", "");
        }
        dir
    }

    fn find<'a>(devices: &'a [Device], bus: &str, class: &str) -> Vec<&'a Device> {
        devices
            .iter()
            .filter(|d| d.bus == bus && d.class == class)
            .collect()
    }

    #[test]
    fn every_kind_is_listed_and_no_raw_serial_or_mac_leaves_the_stick() {
        let dir = machine(false);
        let inventory = collect(dir.path(), &stick());
        for (bus, class) in [
            ("usb", "storage"),
            ("usb", "hid"),
            ("pci", "0200"),
            ("pci", "ethernet"),
            ("bluetooth", "adapter"),
        ] {
            assert!(
                !find(&inventory.devices, bus, class).is_empty(),
                "{bus} {class}"
            );
        }
        let json = serde_json::to_string(&inventory.devices).expect("json");
        for raw in ["BOOTSERIAL", "OTHERSERIAL", "aa:bb:cc:dd:ee:ff", "AA:BB"] {
            assert!(!json.contains(raw), "{raw}");
        }
        let nic = &find(&inventory.devices, "pci", "ethernet")[0];
        let key = fs::read_to_string(dir.path().join(HASH_KEY)).expect("key");
        let expected =
            ck_crypto::sign_tagged(HASH_DOMAIN, key.as_bytes(), b"stick-1:aa:bb:cc:dd:ee:ff");
        assert_eq!(nic.serial_sha256.as_deref(), Some(expected.as_str()));
        assert!(inventory.policy_in_force);
        assert!(inventory.devices.iter().all(|d| d.allowed && !d.blocked));
        assert!(
            DeviceReport {
                trigger: DeviceTrigger::Boot,
                policy_in_force: true,
                devices: inventory.devices
            }
            .is_valid()
        );
    }

    fn nic_hash(dir: &Path, stick: &StickId) -> Option<String> {
        let all = collect(dir, stick).devices;
        all.iter()
            .find(|d| d.class == "ethernet")
            .and_then(|d| d.serial_sha256.clone())
    }

    #[test]
    fn the_hash_is_stable_per_key_and_differs_across_sticks_and_keys() {
        use std::os::unix::fs::PermissionsExt;
        let one = machine(false);
        let first = nic_hash(one.path(), &stick()).expect("hash");
        assert_eq!(first.len(), 64);
        assert_eq!(nic_hash(one.path(), &stick()), Some(first.clone()));
        assert_ne!(
            nic_hash(one.path(), &StickId::parse("stick-2").expect("stick")),
            Some(first.clone())
        );
        let key = one.path().join(HASH_KEY);
        assert_eq!(
            fs::metadata(&key).expect("key").permissions().mode() & 0o777,
            0o600
        );
        // Made once: a later call keeps the file.
        let before = fs::read_to_string(&key).expect("key");
        collect(one.path(), &stick());
        assert_eq!(fs::read_to_string(&key).expect("key"), before);
        let two = machine(false);
        assert_ne!(nic_hash(two.path(), &stick()), Some(first));
    }

    #[test]
    fn a_cut_short_key_file_is_replaced() {
        let dir = machine(false);
        put(dir.path(), HASH_KEY, "short");
        assert!(nic_hash(dir.path(), &stick()).is_some());
    }

    #[test]
    fn without_a_key_the_serial_is_left_out() {
        let dir = machine(false);
        // A folder where the key file should be: it can be neither read nor made.
        fs::create_dir_all(dir.path().join(HASH_KEY)).expect("folder");
        assert_eq!(nic_hash(dir.path(), &stick()), None);
    }

    #[test]
    fn a_control_character_in_a_name_is_dropped() {
        let dir = machine(false);
        let inventory = collect(dir.path(), &stick());
        let drive = inventory
            .devices
            .iter()
            .find(|d| d.name.as_deref() == Some("UltraDrive"));
        assert!(drive.is_some());
    }

    #[test]
    fn a_blocked_disk_is_not_allowed_but_blocked_and_the_boot_stick_stays_allowed() {
        let dir = machine(true);
        let inventory = collect(dir.path(), &stick());
        let disks = find(&inventory.devices, "usb", "storage");
        assert_eq!(disks.len(), 2);
        let blocked: Vec<_> = disks.iter().filter(|d| !d.allowed).collect();
        assert_eq!(blocked.len(), 1);
        assert!(blocked[0].blocked);
        assert!(disks.iter().any(|d| d.allowed && !d.blocked));
        assert!(inventory.policy_in_force);
    }

    /// Links shaped like the kernel's: class entries point into `/sys/devices` by relative paths.
    fn link(root: &Path, at: &str, target: &str) {
        let at = root.join(at);
        fs::create_dir_all(at.parent().expect("parent")).expect("folder");
        symlink(target, at).expect("link");
    }

    fn input(root: &Path, at: &str, bustype: &str, name: &str) {
        put(root, &format!("{at}/name"), name);
        put(root, &format!("{at}/id/bustype"), bustype);
        let id = at.rsplit('/').next().expect("id");
        link(
            root,
            &format!("sys/class/input/{id}"),
            &format!("../../../{at}"),
        );
    }

    #[test]
    fn the_boot_stick_is_marked_once_and_parts_of_the_computer_are_told_from_plugged_ones() {
        let dir = machine(false);
        let root = dir.path();
        put(root, "sys/bus/usb/devices/1-1/removable", "removable");
        put(root, "sys/bus/usb/devices/1-2/removable", "unknown");
        // The stick's own disk: `device` names no bus, only the real path goes through USB.
        let usb_disk = "devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/host0/target0:0:0/0:0:0:0";
        put(root, &format!("sys/{usb_disk}/model"), "Ultra");
        link(root, "sys/block/sda", &format!("../{usb_disk}/block/sda"));
        link(
            root,
            &format!("sys/{usb_disk}/block/sda/device"),
            "../../../0:0:0:0",
        );
        let nvme = "devices/pci0000:00/0000:00:06.0/nvme/nvme0";
        put(root, &format!("sys/{nvme}/model"), "SAMSUNG");
        link(root, "sys/block/nvme0n1", &format!("../{nvme}/nvme0n1"));
        link(root, &format!("sys/{nvme}/nvme0n1/device"), "../../nvme0");
        let camera = "sys/devices/pci0000:00/0000:00:14.0/usb1/1-5";
        put(root, &format!("{camera}/idVendor"), "0408");
        put(root, &format!("{camera}/removable"), "fixed");
        input(
            root,
            &format!("{camera}/1-5:1.0/input/input20"),
            "0003",
            "Camera",
        );
        let mouse = "sys/devices/pci0000:00/0000:00:14.0/usb1/1-6";
        put(root, &format!("{mouse}/idVendor"), "0b05");
        put(root, &format!("{mouse}/removable"), "removable");
        input(
            root,
            &format!("{mouse}/1-6:1.0/input/input21"),
            "0003",
            "Mouse",
        );
        input(
            root,
            "sys/devices/platform/i8042/serio0/input/input0",
            "0011",
            "AT keyboard",
        );
        // hp-wmi gives its input no parent, so it sits in `devices/virtual`; it has only hotkeys.
        let hotkeys = "sys/devices/virtual/input/input7";
        input(root, hotkeys, "0019", "HP WMI hotkeys");
        put(
            root,
            &format!("{hotkeys}/capabilities/key"),
            "10000 0 0 0 0 0 0 4000000000 c0000000000000 0",
        );
        // The same bus and place, but it can type: a program could have made it.
        let typer = "sys/devices/virtual/input/input8";
        input(root, typer, "0019", "Host typer");
        put(root, &format!("{typer}/capabilities/key"), "0 40000000");
        input(root, "sys/devices/virtual/input/input9", "0006", "Typer");
        input(
            root,
            "sys/devices/virtual/misc/uhid/input10",
            "0005",
            "BT mouse",
        );
        for (connector, status) in [
            ("card0-eDP-1", "connected"),
            ("card0-HDMI-A-1", "connected"),
        ] {
            put(root, &format!("sys/class/drm/{connector}/status"), status);
        }

        let devices = collect(root, &stick()).devices;
        let boot: Vec<_> = devices.iter().filter(|d| d.boot == Some(true)).collect();
        assert_eq!(boot.len(), 1);
        assert_eq!(boot[0].internal, Some(false));
        assert_eq!(find(&devices, "scsi", "disk"), Vec::<&Device>::new());
        let named = |name: &str| {
            devices
                .iter()
                .find(|d| d.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("{name}"))
                .internal
        };
        assert_eq!(named("SAMSUNG"), Some(true));
        assert_eq!(named("Camera"), Some(true));
        assert_eq!(named("Mouse"), Some(false));
        assert_eq!(named("AT keyboard"), Some(true));
        assert_eq!(named("HP WMI hotkeys"), Some(true));
        assert_eq!(named("Host typer"), None);
        assert_eq!(named("Typer"), None);
        assert_eq!(named("BT mouse"), Some(false));
        assert_eq!(named("card0-eDP-1"), Some(true));
        assert_eq!(named("card0-HDMI-A-1"), Some(false));
        let other = find(&devices, "usb", "storage")
            .into_iter()
            .find(|d| d.boot.is_none())
            .expect("second drive");
        assert_eq!(other.internal, None);
    }

    #[test]
    fn requested_but_not_applied_is_reported() {
        let dir = machine(true);
        put(dir.path(), "sys/bus/usb/devices/1-2:1.0/authorized", "1");
        let inventory = collect(dir.path(), &stick());
        assert!(!inventory.policy_in_force);
        assert_eq!(inventory.unapplied, ["USB storage"]);
        let other = inventory
            .devices
            .iter()
            .find(|d| !d.allowed)
            .expect("device");
        assert!(!other.blocked);
    }

    #[test]
    fn bluetooth_requested_but_on_is_not_in_force() {
        let dir = machine(false);
        put(dir.path(), "etc/ck/block-bluetooth", "");
        assert_eq!(collect(dir.path(), &stick()).unapplied, ["Bluetooth"]);
        put(dir.path(), "sys/class/rfkill/rfkill0/soft", "1");
        assert!(collect(dir.path(), &stick()).policy_in_force);
    }

    #[test]
    fn a_radio_that_is_off_without_a_block_asked_for_is_not_a_mismatch() {
        let dir = machine(false);
        put(dir.path(), "sys/class/rfkill/rfkill0/soft", "1");
        let inventory = collect(dir.path(), &stick());
        // The Hub flags `allowed == blocked`.
        assert!(inventory.devices.iter().all(|d| d.allowed != d.blocked));
        let radio = |dir: &Path| {
            let all = collect(dir, &stick()).devices;
            let radio = all.iter().find(|d| d.bus == "bluetooth").expect("radio");
            (radio.allowed, radio.blocked)
        };
        assert_eq!(radio(dir.path()), (true, false));
        // With a block asked for, the radio is reported as it is: off is blocked, on is the flagged state.
        put(dir.path(), "etc/ck/block-bluetooth", "");
        assert_eq!(radio(dir.path()), (false, true));
        put(dir.path(), "sys/class/rfkill/rfkill0/soft", "0");
        assert_eq!(radio(dir.path()), (false, false));
    }

    #[test]
    fn more_than_the_limit_is_cut_to_a_valid_report() {
        let dir = machine(false);
        for n in 0..200 {
            put(
                dir.path(),
                &format!("sys/bus/pci/devices/0000:01:{n:02x}.0/vendor"),
                "0x1234",
            );
            put(
                dir.path(),
                &format!("sys/bus/pci/devices/0000:01:{n:02x}.0/device"),
                &format!("0x{n:04x}"),
            );
        }
        let inventory = collect(dir.path(), &stick());
        assert_eq!(inventory.devices.len(), MAX_DEVICES);
    }

    #[test]
    fn the_reporter_queues_a_boot_report_then_only_changes() {
        let dir = machine(false);
        let queue_dir = tempfile::tempdir().expect("queue");
        let queue = Queue::open(queue_dir.path()).expect("queue");
        let stick = stick();
        let mut reporter = Reporter::default();
        let digest = reporter
            .round(dir.path(), &queue, (&stick, "boot-1"))
            .expect("digest");
        // Within the minute nothing is read again.
        reporter.last_scan = None;
        assert_eq!(
            reporter.round(dir.path(), &queue, (&stick, "boot-1")),
            Some(digest.clone())
        );
        put(dir.path(), "sys/bus/usb/devices/1-4/idVendor", "1234");
        put(dir.path(), "sys/bus/usb/devices/1-4/idProduct", "5678");
        reporter.last_scan = None;
        let changed = reporter
            .round(dir.path(), &queue, (&stick, "boot-1"))
            .expect("digest");
        assert_ne!(changed, digest);
        let events = queue.pending().expect("pending");
        let reports: Vec<DeviceReport> = events
            .iter()
            .map(|(_, event)| serde_json::from_value(event.payload.clone()).expect("report"))
            .collect();
        assert_eq!(
            reports.iter().map(|r| r.trigger).collect::<Vec<_>>(),
            [DeviceTrigger::Boot, DeviceTrigger::Change]
        );
        assert_eq!(devices_sha256(&reports[1].devices), changed);
        // The controls going out of force is a change too, though no device differs, and the flap limit does not
        // hold it back.
        put(dir.path(), "etc/ck/block-bluetooth", "");
        reporter.last_scan = None;
        reporter.round(dir.path(), &queue, (&stick, "boot-1"));
        let last = queue.pending().expect("pending").pop().expect("event").1;
        let last: DeviceReport = serde_json::from_value(last.payload).expect("report");
        assert!(!last.policy_in_force);
    }
}

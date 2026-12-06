use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use ck_agent_config::{Root, apply_basics, boot_usb_devices, load, usb_storage_blocked};
use tempfile::TempDir;

const SETTINGS: &str = r#"{
    "schema": 1, "stick_id": "03c9f556", "created_at": "2026-11-10T15:22", "token": "the-secret",
    "team": "Team A", "site": "Lab 1", "allowed_domains": ["example.org"]
}"#;

const RULES: &str = "run/udev/rules.d/60-ck-block-usb-storage.rules";

fn machine(settings: &str) -> (TempDir, Root) {
    let dir = TempDir::new().expect("temp dir");
    let folder = dir.path().join("ck-config");
    fs::create_dir_all(&folder).expect("config folder");
    fs::write(folder.join("config.json"), settings).expect("settings");
    let root = Root::new(dir.path());
    (dir, root)
}

fn booted_from_usb(dir: &Path, port: &str) {
    fs::create_dir_all(dir.join("proc/self")).expect("proc");
    fs::write(
        dir.join("proc/self/mountinfo"),
        "26 1 8:1 / / rw,noatime - ext4 /dev/sda1 rw\n30 26 8:0 / /boot/efi rw - vfat /dev/sda1 rw\n",
    )
    .expect("mountinfo");
    fs::create_dir_all(dir.join("sys/dev/block")).expect("block");
    symlink(
        format!(
            "../../devices/pci0000:00/0000:00:14.0/usb1/{port}/{port}:1.0/host6/target6:0:0/6:0:0:0/block/sda/sda1"
        ),
        dir.join("sys/dev/block/8:1"),
    )
    .expect("link");
}

fn storage_interface(dir: &Path, name: &str, authorized: &str) {
    let folder = dir.join("sys/bus/usb/devices").join(name);
    fs::create_dir_all(&folder).expect("interface");
    fs::write(folder.join("bInterfaceClass"), "08\n").expect("class");
    fs::write(folder.join("authorized"), authorized).expect("authorized");
}

#[test]
fn nothing_is_blocked_unless_the_settings_ask_for_it() {
    let (dir, root) = machine(SETTINGS);
    apply_basics(&root, &load(&root).expect("settings")).expect("apply");
    assert!(!dir.path().join(RULES).exists());
    assert!(!dir.path().join("etc/ck/block-usb-storage").exists());
}

#[test]
fn the_stick_keeps_its_own_interface_and_every_other_storage_interface_is_switched_off() {
    let asked = SETTINGS.replace(r#""team""#, r#""block_usb_storage": true, "team""#);
    let (dir, root) = machine(&asked);
    booted_from_usb(dir.path(), "1-2");
    assert_eq!(boot_usb_devices(&root), ["1-2"]);
    apply_basics(&root, &load(&root).expect("settings")).expect("apply");

    assert_eq!(
        fs::read_to_string(dir.path().join("etc/ck/block-usb-storage")).expect("marker"),
        "1\n"
    );
    let rules = fs::read_to_string(dir.path().join(RULES)).expect("rules");
    let lines: Vec<&str> = rules.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(lines.len(), 3, "{rules}");
    assert!(
        lines[0].contains(r#"KERNEL=="1-2:*", GOTO="ck_usb_storage_end""#),
        "{rules}"
    );
    assert!(lines[0].contains(r#"ATTR{bInterfaceClass}=="06|08""#));
    assert!(lines[1].contains(r#"ATTR{authorized}="0""#), "{rules}");
    assert!(!lines[1].contains("GOTO"));
    assert_eq!(lines[2], r#"LABEL="ck_usb_storage_end""#);
    // tools/qemu-smoke tries this same rule on a USB disk in a virtual machine (check CK59).
    let smoke = include_str!("../../../../tools/qemu-smoke");
    assert!(
        smoke.contains(&lines[1].replace('"', "\\\"")),
        "tools/qemu-smoke does not use the blocking rule: {}",
        lines[1]
    );

    // The next boot has settings without the block: the old rules must not stay behind.
    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    apply_basics(&root, &load(&root).expect("settings")).expect("apply");
    assert!(!dir.path().join(RULES).exists());
    assert!(!dir.path().join("etc/ck/block-usb-storage").exists());
}

#[test]
fn a_stick_that_is_not_on_usb_keeps_no_device_and_the_rule_blocks_all_storage() {
    let asked = SETTINGS.replace(r#""team""#, r#""block_usb_storage": true, "team""#);
    let (dir, root) = machine(&asked);
    assert_eq!(boot_usb_devices(&root), Vec::<String>::new());
    apply_basics(&root, &load(&root).expect("settings")).expect("apply");
    let rules = fs::read_to_string(dir.path().join(RULES)).expect("rules");
    assert!(!rules.contains("KERNEL=="), "{rules}");
}

#[test]
fn a_port_name_that_is_not_a_port_is_never_put_into_a_rule() {
    let asked = SETTINGS.replace(r#""team""#, r#""block_usb_storage": true, "team""#);
    let (dir, root) = machine(&asked);
    booted_from_usb(dir.path(), "1-2");
    // A device name with a quote cannot come from the kernel, but the rule must still not trust it.
    fs::remove_file(dir.path().join("sys/dev/block/8:1")).expect("remove");
    symlink(
        "../../devices/usb1/1-2\"/x",
        dir.path().join("sys/dev/block/8:1"),
    )
    .expect("link");
    assert_eq!(boot_usb_devices(&root), Vec::<String>::new());
}

#[test]
fn the_report_says_whether_the_other_storage_interfaces_are_off() {
    let (dir, root) = machine(SETTINGS);
    assert_eq!(usb_storage_blocked(&root), None, "no storage at all");
    booted_from_usb(dir.path(), "1-2");
    storage_interface(dir.path(), "1-2:1.0", "1\n");
    assert_eq!(
        usb_storage_blocked(&root),
        None,
        "the stick itself does not count"
    );
    storage_interface(dir.path(), "1-3:1.0", "0\n");
    assert_eq!(usb_storage_blocked(&root), Some(true));
    storage_interface(dir.path(), "1-4:1.0", "1\n");
    assert_eq!(usb_storage_blocked(&root), Some(false));

    fs::remove_file(dir.path().join("sys/bus/usb/devices/1-4:1.0/authorized")).expect("remove");
    storage_interface(dir.path(), "1-4:1.0", "0\n");
    fs::remove_file(
        dir.path()
            .join("sys/bus/usb/devices/1-4:1.0/bInterfaceClass"),
    )
    .expect("remove");
    assert_eq!(
        usb_storage_blocked(&root),
        Some(false),
        "an interface that cannot be read is not shown to be blocked"
    );
}

#[test]
fn overlay_and_dm_verity_roots_still_find_their_boot_usb_device() {
    // `--read-only-root`: `/` is an overlay (`0:25`), while `/ck-config`, `/state`, `/boot/efi`
    // sit on the USB stick.
    let dir = TempDir::new().expect("temp dir");
    let root = Root::new(dir.path());
    fs::create_dir_all(dir.path().join("proc/self")).expect("proc");
    fs::create_dir_all(dir.path().join("sys/dev/block")).expect("block");
    fs::write(
        dir.path().join("proc/self/mountinfo"),
        "26 1 0:25 / / rw - overlay overlay rw\n\
         30 26 8:2 / /ck-config rw - vfat /dev/sda2 rw\n\
         31 26 8:3 / /state rw - ext4 /dev/sda3 rw\n\
         32 26 8:1 / /boot/efi rw - vfat /dev/sda1 rw\n",
    )
    .expect("mountinfo");
    symlink(
        "../../devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/host6/target6:0:0/6:0:0:0/block/sda/sda3",
        dir.path().join("sys/dev/block/8:3"),
    )
    .expect("link");
    assert_eq!(boot_usb_devices(&root), ["1-2"]);

    // `--verity`: `/` (or `/media/ck-ro`) is `dm-0` (`253:0`), which is virtual and lists the
    // backing USB partition under `slaves/`.
    let dm_dir = TempDir::new().expect("temp dir");
    let dm_root = Root::new(dm_dir.path());
    fs::create_dir_all(dm_dir.path().join("proc/self")).expect("proc");
    fs::create_dir_all(dm_dir.path().join("sys/dev/block/253:0/slaves")).expect("slaves");
    fs::write(
        dm_dir.path().join("proc/self/mountinfo"),
        "26 1 0:25 / / rw - overlay overlay rw\n\
         27 26 253:0 / /media/ck-ro ro - ext4 /dev/mapper/ckroot ro\n",
    )
    .expect("mountinfo");
    symlink(
        "../../devices/virtual/block/dm-0",
        dm_dir.path().join("sys/dev/block/253:0/dm-link-unused"),
    )
    .expect("unused");
    symlink(
        "../../../pci0000:00/0000:00:14.0/usb1/1-4/1-4:1.0/host6/target6:0:0/6:0:0:0/block/sda/sda4",
        dm_dir.path().join("sys/dev/block/253:0/slaves/sda4"),
    )
    .expect("slave link");
    assert_eq!(boot_usb_devices(&dm_root), ["1-4"]);

    // Direct `dm-0` mounted as `/` without overlay also resolves via `slaves/`.
    fs::write(
        dm_dir.path().join("proc/self/mountinfo"),
        "26 1 253:0 / / ro - ext4 /dev/mapper/ckroot ro\n",
    )
    .expect("mountinfo");
    assert_eq!(boot_usb_devices(&dm_root), ["1-4"]);

    // When `/media/ck-ro` already identifies the boot stick, a second USB disk mounted at `/boot/efi`
    // by label is NOT exempted.
    fs::create_dir_all(dm_dir.path().join("sys/dev/block")).expect("block");
    symlink(
        "../../devices/pci0000:00/0000:00:14.0/usb1/1-9/1-9:1.0/host7/target7:0:0/7:0:0:0/block/sdb/sdb1",
        dm_dir.path().join("sys/dev/block/8:17"),
    )
    .expect("rogue efi link");
    fs::write(
        dm_dir.path().join("proc/self/mountinfo"),
        "26 1 0:25 / / rw - overlay overlay rw\n\
         27 26 253:0 / /media/ck-ro ro - ext4 /dev/mapper/ckroot ro\n\
         32 26 8:17 / /boot/efi rw - vfat /dev/sdb1 rw\n",
    )
    .expect("mountinfo");
    assert_eq!(boot_usb_devices(&dm_root), ["1-4"]);
}

#[test]
fn hostile_mountinfo_and_sysfs_links_never_panic_or_return_invalid_names() {
    let dir = TempDir::new().expect("temp dir");
    let root = Root::new(dir.path());
    fs::create_dir_all(dir.path().join("proc/self")).expect("proc");
    fs::create_dir_all(dir.path().join("sys/dev/block/253:0/slaves")).expect("slaves");
    fs::create_dir_all(dir.path().join("sys/class/block")).expect("class");

    // Truncated lines alongside a virtual `/` and `/state`.
    fs::write(
        dir.path().join("proc/self/mountinfo"),
        "\n26\n26 1 253:0\n26 1 0:25 / /\n27 26 253:0 / /state rw - ext4 /dev/mapper/s rw\n",
    )
    .expect("mountinfo");
    // Malformed USB port names via `slaves/` and `/sys/class/block/`, plus a missing link target.
    symlink(
        "../../devices/usb1/1-2\"bad/block/sda",
        dir.path().join("sys/dev/block/253:0/slaves/bad1"),
    )
    .expect("bad1");
    symlink(
        "../../devices/usb1/1-abc/block/sdb",
        dir.path().join("sys/class/block/bad2"),
    )
    .expect("bad2");
    fs::write(
        dir.path().join("sys/dev/block/253:0/slaves/bad2"),
        "not-a-symlink",
    )
    .expect("regular file");
    assert_eq!(boot_usb_devices(&root), Vec::<String>::new());
}

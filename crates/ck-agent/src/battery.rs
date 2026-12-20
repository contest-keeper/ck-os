//! The laptop's battery, from `/sys/class/power_supply`, for the heartbeat. A PC has none.
use std::path::Path;

use ck_agent_config::read_trimmed;
use ck_protocol::Battery;

const FOLDER: &str = "sys/class/power_supply";

/// The first system battery (BAT0 before BAT1), or `None` on a PC or when its level cannot be read.
/// `scope=Device` supplies are the batteries of a wireless mouse or keyboard, not the laptop's.
pub fn read(root: &Path) -> Option<Battery> {
    let mut names: Vec<String> = std::fs::read_dir(root.join(FOLDER))
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        let dir = root.join(FOLDER).join(&name);
        if read_trimmed(&dir, "type").as_deref() != Some("Battery")
            || read_trimmed(&dir, "scope").as_deref() == Some("Device")
        {
            continue;
        }
        let Some(percent) = read_trimmed(&dir, "capacity").and_then(|c| c.parse::<u8>().ok())
        else {
            continue;
        };
        // Anything but "Discharging" (Charging, Full, Not charging) means mains is connected.
        let charging = read_trimmed(&dir, "status").as_deref() != Some("Discharging");
        return Some(Battery {
            percent: percent.min(100),
            charging,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(FOLDER).join(name);
        fs::create_dir_all(&dir).expect("dir");
        for (file, content) in files {
            fs::write(dir.join(file), content).expect("file");
        }
    }

    #[test]
    fn a_pc_has_no_battery_and_a_laptop_reports_level_and_charging() {
        let dir = TempDir::new().expect("temp dir");
        assert_eq!(read(dir.path()), None);
        supply(dir.path(), "AC", &[("type", "Mains\n"), ("online", "1\n")]);
        assert_eq!(read(dir.path()), None, "mains is not a battery");
        supply(
            dir.path(),
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("capacity", "14\n"),
                ("status", "Discharging\n"),
            ],
        );
        assert_eq!(
            read(dir.path()),
            Some(Battery {
                percent: 14,
                charging: false
            })
        );
        supply(dir.path(), "BAT0", &[("status", "Not charging\n")]);
        assert!(read(dir.path()).expect("battery").charging);
    }

    #[test]
    fn a_mouse_battery_and_unreadable_levels_are_skipped() {
        let dir = TempDir::new().expect("temp dir");
        supply(
            dir.path(),
            "hid-1",
            &[
                ("type", "Battery\n"),
                ("scope", "Device\n"),
                ("capacity", "5\n"),
                ("status", "Discharging\n"),
            ],
        );
        supply(
            dir.path(),
            "BAT0",
            &[("type", "Battery\n"), ("capacity", "n/a\n")],
        );
        assert_eq!(read(dir.path()), None);
        supply(
            dir.path(),
            "BAT1",
            &[
                ("type", "Battery\n"),
                ("capacity", "250\n"),
                ("status", "Full\n"),
            ],
        );
        assert_eq!(
            read(dir.path()),
            Some(Battery {
                percent: 100,
                charging: true
            }),
            "an impossible level is capped"
        );
    }
}

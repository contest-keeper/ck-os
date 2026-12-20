use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ck_protocol::{Settings, StickConfig, UploadMode, Wifi, WifiSecurity};

use crate::error::Error;
use crate::load::Loaded;
use crate::root::{Root, remove};
use crate::sites::{apply_saved, merged};
use crate::trust::{APPLIED_COPY, encode_applied_copy};
use crate::usb_storage::{BLOCK_USB_STORAGE, RULES as USB_STORAGE_RULES, boot_usb_devices, rules};

const CONFIG_COPY: &str = "/etc/ck/config.json";
const CONFIG_HASH: &str = "/etc/ck/config.sha256";
const PRIVACY_NOTICE: &str = "/etc/ck/privacy-notice.txt";
/// The language `ck-privacy` shows first: one code and a newline. Absent means English.
const NOTICE_LANGUAGE: &str = "/etc/ck/notice-language";
const RECORDING_CONF: &str = "/etc/ck/recording.conf";
const TEAM: &str = "/etc/ck/team";
const SITE: &str = "/etc/ck/site";
/// The Wi-Fi network of the venue, as a `NetworkManager` connection that only root can read.
pub const WIFI_CONNECTION: &str = "/etc/NetworkManager/system-connections/ck-wifi.nmconnection";
/// Exists while the settings ask for Bluetooth to be blocked. The self-test reads it back.
pub const BLOCK_BLUETOOTH: &str = "/etc/ck/block-bluetooth";
/// Exists from the boot that stops asking for Bluetooth to be blocked until `rfkill unblock` has worked, so a
/// failed attempt is tried again at the next boot.
const UNBLOCK_BLUETOOTH_PENDING: &str = "/etc/ck/unblock-bluetooth";

/// The admin's own Bluetooth choice from the stick (ck-admin-settings-apply): `true` or `false`.
const BLUETOOTH_OVERRIDE: &str = "/var/lib/ck/overrides/block_bluetooth";

/// Whether Bluetooth is to be blocked at this boot. The admin's choice made on the stick beats the signed
/// settings until the admin resets it; a missing or unreadable file means no choice was made.
#[must_use]
pub fn block_bluetooth_wanted(root: &Root, signed: bool) -> bool {
    match fs::read_to_string(root.path(BLUETOOTH_OVERRIDE))
        .as_deref()
        .map(str::trim)
    {
        Ok("true") => true,
        Ok("false") => false,
        _ => signed,
    }
}

/// Whether Bluetooth still has to be switched on again after an earlier boot blocked it.
#[must_use]
pub fn bluetooth_unblock_pending(root: &Root) -> bool {
    root.path(UNBLOCK_BLUETOOTH_PENDING).exists()
}

/// Whether Bluetooth has to be switched on again at this boot: a note is pending, or an earlier boot's block
/// marker is still there because this boot's file writes stopped before they reached it.
#[must_use]
pub fn bluetooth_unblock_needed(root: &Root) -> bool {
    bluetooth_unblock_pending(root) || root.path(BLOCK_BLUETOOTH).exists()
}

/// Says that Bluetooth was switched on again, so the next boot does not try it once more.
pub fn finish_bluetooth_unblock(root: &Root) -> Result<(), Error> {
    remove(root, UNBLOCK_BLUETOOTH_PENDING)
}
/// Exists while the settings let the contestant add networks. polkit takes the first answer in file
/// name order, so the `50-` name puts it ahead of the image's deny rule `54-ck-network.rules`.
const ALLOW_WIFI_RULE: &str = "/etc/polkit-1/rules.d/50-ck-wifi-allow.rules";
/// Only adding and editing the contestant's own connections. Modifying system connections, sharing a hotspot, and changing global DNS stay denied.
const ALLOW_WIFI: &str = r#"// Written at boot by ck-agent: the settings allow other Wi-Fi networks.
polkit.addRule(function (action, subject) {
  if (subject.user === "contestant" &&
      action.id === "org.freedesktop.NetworkManager.settings.modify.own") {
    return polkit.Result.YES;
  }
});
"#;
pub(crate) const SQUID_ALLOWLIST: &str = "/etc/squid/acl_allowed_domains.txt";

pub(crate) const GENERATED: &str = "# Written at boot by ck-agent from the admin tool settings\n";

/// Applies the settings that need no restart of anything: the root-only copy of the settings and
/// its hash, team and site, the recorder settings and the proxy allowlist.
///
/// Each file is replaced on its own, so a crash part-way leaves a mix of old and new files. That is
/// fine because the agent runs this at every boot and every step overwrites its file: the next
/// run brings all of them in line. The copy of the settings and its hash come last, so a failure
/// part-way never reports settings as applied that are not.
pub fn apply_basics(root: &Root, loaded: &Loaded) -> Result<(), Error> {
    let settings = &loaded.config.settings;

    // First, so the radio's marker is kept even when a later file write fails: the agent blocks or unblocks
    // the radio at this boot whatever else went wrong, and the next boot has to know which.
    if block_bluetooth_wanted(root, settings.block_bluetooth) {
        write(
            root,
            BLOCK_BLUETOOTH,
            b"1
",
            0o644,
        )?;
        remove(root, UNBLOCK_BLUETOOTH_PENDING)?;
    } else {
        // The pending note goes down before the block marker goes, so a crash in between still unblocks.
        if root.path(BLOCK_BLUETOOTH).exists() {
            write(
                root,
                UNBLOCK_BLUETOOTH_PENDING,
                b"1
",
                0o644,
            )?;
        }
        remove(root, BLOCK_BLUETOOTH)?;
    }

    // Early, so a later failure cannot leave an earlier boot's permission in place.
    if settings.allow_other_wifi {
        write(root, ALLOW_WIFI_RULE, ALLOW_WIFI.as_bytes(), 0o644)?;
    } else {
        remove(root, ALLOW_WIFI_RULE)?;
    }

    if let Some(notice) = settings
        .privacy_notice
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        write(root, PRIVACY_NOTICE, notice.as_bytes(), 0o644)?;
    } else {
        remove(root, PRIVACY_NOTICE)?;
    }
    // The settings are validated on load, so the code is 2 or 3 lowercase ASCII letters here.
    if let Some(code) = settings.notice_language.as_deref() {
        write(root, NOTICE_LANGUAGE, format!("{code}\n").as_bytes(), 0o644)?;
    } else {
        remove(root, NOTICE_LANGUAGE)?;
    }

    write(
        root,
        TEAM,
        format!("{}\n", settings.team.trim()).as_bytes(),
        0o644,
    )?;
    write(
        root,
        SITE,
        format!("{}\n", settings.site.trim()).as_bytes(),
        0o644,
    )?;
    let window = crate::effective_contest_window(root, &loaded.sha256, settings.contest_window);
    crate::publish_countdown(root, window, None)?;
    write(
        root,
        RECORDING_CONF,
        recording_conf(&loaded.config, window, time::OffsetDateTime::now_utc()).as_bytes(),
        0o644,
    )?;

    if settings.block_usb_storage {
        write(root, BLOCK_USB_STORAGE, b"1\n", 0o644)?;
        let keep = boot_usb_devices(root);
        write(root, USB_STORAGE_RULES, rules(&keep).as_bytes(), 0o644)?;
    } else {
        remove(root, BLOCK_USB_STORAGE)?;
        remove(root, USB_STORAGE_RULES)?;
    }
    match &settings.wifi {
        Some(wifi) => write(
            root,
            WIFI_CONNECTION,
            wifi_connection(wifi).as_bytes(),
            0o600,
        )?,
        None => remove(root, WIFI_CONNECTION)?,
    }

    apply_saved(root, settings)?;

    // Last: the copy and its hash say "these settings are applied" (the self-test compares the hash, and a
    // refused file falls back to the copy), so they must not move ahead of the files they describe.
    // Persist settings and their Hub signature together in one atomic file replacement.
    let persistent = encode_applied_copy(loaded)?;
    write(root, APPLIED_COPY, &persistent, 0o600)?;
    write(root, CONFIG_COPY, &loaded.raw, 0o600)?;
    write(
        root,
        CONFIG_HASH,
        format!("{}\n", loaded.sha256).as_bytes(),
        0o644,
    )?;
    Ok(())
}

/// The `NetworkManager` keyfile for the venue network. The password is only in this file, which is
/// written with mode 0600 from the start, and in the root-only copy of the settings.
fn wifi_connection(wifi: &Wifi) -> String {
    let mut lines = vec![
        "[connection]".to_owned(),
        "id=ck-wifi".to_owned(),
        "uuid=6f0a8d52-3c1e-4f6b-9a5d-2f7e8b1c4a90".to_owned(),
        "type=wifi".to_owned(),
        "autoconnect=true".to_owned(),
        String::new(),
        "[wifi]".to_owned(),
        "mode=infrastructure".to_owned(),
        format!("ssid={}", keyfile_value(&wifi.ssid)),
    ];
    if wifi.hidden {
        lines.push("hidden=true".to_owned());
    }
    lines.push(String::new());
    // No `security` is an old file: WPA2 personal when there is a password, open when there is none.
    let key_mgmt = match wifi.security {
        Some(WifiSecurity::Open) => None,
        Some(WifiSecurity::Wpa3Sae) => Some("sae"),
        // Enterprise is refused by validation; it never reaches here with a usable profile.
        Some(WifiSecurity::WpaPsk | WifiSecurity::WpaEnterprise) | None => Some("wpa-psk"),
    };
    if let (Some(key_mgmt), Some(password)) = (key_mgmt, &wifi.password) {
        lines.push("[wifi-security]".to_owned());
        lines.push(format!("key-mgmt={key_mgmt}"));
        lines.push(format!("psk={}", keyfile_value(password.expose())));
        lines.push(String::new());
    }
    for line in ["[ipv4]", "method=auto", "", "[ipv6]", "method=auto"] {
        lines.push(line.to_owned());
    }
    lines.join("\n") + "\n"
}

/// A value as the keyfile reader wants it: a backslash is written twice and a space at either end
/// as a backslash and `s`, because the reader would drop the space.
fn keyfile_value(value: &str) -> String {
    let doubled = value.replace('\\', "\\\\");
    let core = doubled.trim_matches(' ');
    let leading = doubled.chars().take_while(|c| *c == ' ').count();
    let trailing = if core.is_empty() {
        0
    } else {
        doubled.chars().rev().take_while(|c| *c == ' ').count()
    };
    let space = "\\s";
    let mut out = space.repeat(leading);
    if core.is_empty() {
        return out;
    }
    out.push_str(core);
    out.push_str(&space.repeat(trailing));
    out
}

/// Where the copies of the image's files that live in Chromium's policy folder are kept.
const CHROMIUM_COPIES: &str = "/etc/ck/image-copies";

/// Where `suffix` (`.ck-image` or `.ck-image-absent`) of `absolute` is kept. Chromium reads EVERY file in its
/// policy folder as JSON, not only `*.json`, and a later name wins: a `20-ck-branding.json.ck-image` next to the
/// branding file would override it with the image's bookmarks and home page. Those copies live elsewhere.
pub(crate) fn copy_path(absolute: &str, suffix: &str) -> String {
    match absolute.strip_prefix(crate::branding::CHROMIUM_POLICY_DIR) {
        Some(name) if name.starts_with('/') => format!("{CHROMIUM_COPIES}{name}{suffix}"),
        _ => format!("{absolute}{suffix}"),
    }
}

/// Where the image's own version of a file the settings can change is kept, the first time it is changed.
pub(crate) fn image_copy_path(absolute: &str) -> String {
    copy_path(absolute, ".ck-image")
}

/// Like `Path::exists`, but an error other than "not there" is reported instead of read as "not there".
fn exists(root: &Root, absolute: &str) -> Result<bool, Error> {
    root.path(absolute)
        .try_exists()
        .map_err(|e| Error::io(format!("checking {absolute}"), e))
}

pub(crate) fn image_absent_path(absolute: &str) -> String {
    copy_path(absolute, ".ck-image-absent")
}

/// Keeps the image's own version of `absolute` before the settings first replace it, so a setting that
/// is later taken away can bring it back. Only the first copy is kept: it is the image's, never ours.
pub(crate) fn keep_image_copy(root: &Root, absolute: &str) -> Result<(), Error> {
    let copy = image_copy_path(absolute);
    let absent = image_absent_path(absolute);
    if exists(root, &copy)? || exists(root, &absent)? {
        return Ok(());
    }
    match fs::read(root.path(absolute)) {
        Ok(original) => write(root, &copy, &original, 0o644),
        // The image has no such file: say so, so that taking the setting away removes ours again.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => write(
            root, &absent, b"absent
", 0o644,
        ),
        Err(e) => Err(Error::io(format!("reading {absolute}"), e)),
    }
}

/// Puts the image's own version of `absolute` back, when the settings changed it before. Nothing to do
/// when they never did.
pub(crate) fn restore_image_copy(root: &Root, absolute: &str) -> Result<(), Error> {
    match fs::read(root.path(&image_copy_path(absolute))) {
        Ok(original) => write(root, absolute, &original, 0o644),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if exists(root, &image_absent_path(absolute))? {
                remove(root, absolute)?;
            }
            Ok(())
        }
        Err(e) => Err(Error::io(format!("reading the image's {absolute}"), e)),
    }
}

/// The image's own version of the proxy's list, or `None` when the image has none.
pub(crate) fn image_list(root: &Root) -> Result<Option<String>, Error> {
    let copy = image_copy_path(SQUID_ALLOWLIST);
    let path = if exists(root, &copy)? {
        copy.as_str()
    } else if exists(root, &image_absent_path(SQUID_ALLOWLIST))? {
        return Ok(None);
    } else {
        // Never changed, so the file in place is the image's.
        SQUID_ALLOWLIST
    };
    match fs::read_to_string(root.path(path)) {
        Ok(list) => Ok(Some(list)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(
            format!("reading the image's {SQUID_ALLOWLIST}"),
            e,
        )),
    }
}

/// The shortest wait after the desktop appears before the recorder starts.
const MIN_START_DELAY_S: u64 = 30;

/// Shell variables that `ck-recorder` reads with `.`.
fn recording_conf(
    config: &StickConfig,
    window: Option<ck_protocol::ContestWindow>,
    now: time::OffsetDateTime,
) -> String {
    let recording = &config.settings.recording;
    // A stick that reboots inside the contest window records at once: the notice was shown at the first boot (L11).
    let in_window = window.is_some_and(|window| {
        window.start.as_offset_date_time() <= now && now < window.end.as_offset_date_time()
    });
    let delay = if in_window {
        0
    } else {
        // The contestant must have the privacy notice on screen before anything is recorded.
        recording.start_delay_s.max(MIN_START_DELAY_S)
    };
    let mut conf = format!(
        "{GENERATED}MODE={}\nSTART_DELAY={delay}\n",
        recording.mode.as_str(),
    );
    if let Some(start_at) = recording.start_at {
        let _ = writeln!(conf, "START_AT=\"{start_at}\"");
    }
    if let Some(interval) = recording.snapshot_interval_s {
        let _ = writeln!(conf, "SNAPSHOT_INTERVAL={interval}");
    }
    if let Some(recipient) = &config.settings.data_recipient {
        // Settings validation restricts the recipient to the age public key alphabet.
        let _ = writeln!(conf, "DATA_RECIPIENT={recipient}");
    } else if config.settings.api.url.is_empty() {
        // Only a stick with no Hub has no organisation key to wait for. The recorder refuses plaintext
        // without this line, so a lost or unreadable recipient never turns into clear recordings.
        let _ = writeln!(conf, "ALLOW_PLAINTEXT=1");
    }
    if matches!(
        recording.upload,
        UploadMode::AfterContest | UploadMode::DuringContest
    ) {
        let _ = writeln!(conf, "UPLOAD_STICK={}", config.stick_id);
    }
    conf
}

/// One site per line with a leading dot, so Squid also allows the subdomains.
pub(crate) fn allowlist(settings: &Settings) -> Option<String> {
    let sites: Vec<String> = settings
        .network
        .allowed_domains
        .iter()
        .map(|site| format!(".{}", site.trim_start_matches('.')))
        .collect();
    if sites.is_empty() {
        return None;
    }
    Some(merged(
        &sites.join(
            "
",
        ),
        &[],
    ))
}

/// Replaces the file in one step, so a crash never leaves a half-written file: the content goes to
/// a new file next to it, is flushed to disk, and is then renamed over the old one.
pub fn write(root: &Root, absolute: &str, content: &[u8], mode: u32) -> Result<(), Error> {
    let path = root.path(absolute);
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)
        .map_err(|e| Error::io(format!("creating the folder of {absolute}"), e))?;

    let mut temporary_name = path.as_os_str().to_owned();
    temporary_name.push(".ck-tmp");
    let temporary = PathBuf::from(temporary_name);

    let result =
        write_new_file(&temporary, content, mode).and_then(|()| fs::rename(&temporary, &path));
    if let Err(e) = result {
        let _ = fs::remove_file(&temporary);
        return Err(Error::io(format!("writing {absolute}"), e));
    }
    sync_folder(folder);
    Ok(())
}

/// Writes a new file that has its final `mode` from the start, so a root-only file is never readable
/// by anyone else, not even for a moment. A leftover from an interrupted run is replaced.
fn write_new_file(path: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    let _ = fs::remove_file(path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    set_creation_mode(&mut options, mode);
    let mut file = options.open(path)?;
    file.write_all(content)?;
    file.sync_all()
}

#[cfg(unix)]
fn set_creation_mode(options: &mut OpenOptions, mode: u32) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(mode);
}

/// Makes the rename survive a power loss. Best effort: not every system can flush a folder.
#[cfg(unix)]
fn sync_folder(folder: &Path) {
    if let Ok(handle) = fs::File::open(folder) {
        let _ = handle.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conf_at(now: &str) -> String {
        let mut config: StickConfig = serde_json::from_str(
            r#"{"schema":1,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"t","recording":{"mode":"low"}}"#,
        )
        .expect("config");
        config.settings.contest_window = Some(ck_protocol::ContestWindow {
            start: "2026-12-10T08:00:00Z".parse().expect("start"),
            end: "2026-12-10T13:00:00Z".parse().expect("end"),
        });
        let now = time::OffsetDateTime::parse(now, &time::format_description::well_known::Rfc3339)
            .expect("now");
        recording_conf(&config, config.settings.contest_window, now)
    }

    #[test]
    fn plaintext_is_allowed_only_for_a_stick_with_no_hub_and_no_recipient() {
        let conf = |hub: &str, recipient: &str| {
            let json = format!(
                r#"{{"schema":1,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"t","api":{{"url":"{hub}"}}{recipient}}}"#
            );
            let config: StickConfig = serde_json::from_str(&json).expect("config");
            recording_conf(&config, None, time::OffsetDateTime::now_utc())
        };
        let key =
            r#","data_recipient":"age15feryxhrdz9m6y09mr8wrerwzgj6f8ntxvhxyrdlm5aahn0t09nl4ujy86""#;
        assert!(conf("", "").contains("ALLOW_PLAINTEXT=1"));
        assert!(!conf("https://hub.example", "").contains("ALLOW_PLAINTEXT"));
        let keyed = conf("", key);
        assert!(keyed.contains("DATA_RECIPIENT=age1") && !keyed.contains("ALLOW_PLAINTEXT"));
    }

    #[test]
    fn the_recorder_starts_at_once_only_while_the_contest_window_covers_now() {
        assert!(
            conf_at("2026-12-10T09:00:00Z")
                .lines()
                .any(|l| l == "START_DELAY=0")
        );
        for outside in ["2026-12-10T07:59:59Z", "2026-12-10T13:00:00Z"] {
            assert!(
                !conf_at(outside).lines().any(|l| l == "START_DELAY=0"),
                "{outside}"
            );
        }
    }
}

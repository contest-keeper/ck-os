use std::fs;

use ck_agent_config::{Error, Root, apply_basics, load, write_refusal};
use ck_protocol::Problem;
use tempfile::TempDir;

const SETTINGS: &str = r#"{
    "schema": 1,
    "stick_id": "03c9f556",
    "created_at": "2026-11-10T15:22",
    "token": "the-secret",
    "team": " Team A ",
    "site": "Lab 1",
    "allowed_domains": ["example.org", ".docs.example.org"],
    "recording": {"mode": "standard", "start_delay_s": 30, "start_at": "2026-11-15T09:00", "snapshot_interval_s": 5}
}"#;

fn stick(settings: &str) -> (TempDir, Root) {
    let dir = TempDir::new().expect("temp dir");
    let root = Root::new(dir.path());
    let folder = dir.path().join("ck-config");
    fs::create_dir_all(&folder).expect("config folder");
    fs::write(folder.join("config.json"), settings).expect("settings");
    (dir, root)
}

fn read(dir: &TempDir, path: &str) -> String {
    fs::read_to_string(dir.path().join(path)).expect(path)
}

#[test]
fn publishes_only_the_notice_text_and_removes_it_if_the_settings_drop_it() {
    let mut settings: serde_json::Value = serde_json::from_str(SETTINGS).expect("settings");
    let notice = "Organiser privacy notice\nA <tag> & a second line.\n";
    settings["privacy_notice"] = notice.into();
    let (dir, root) = stick(&settings.to_string());
    apply_basics(&root, &load(&root).expect("settings with notice")).expect("apply notice");
    let path = "etc/ck/privacy-notice.txt";
    assert_eq!(read(&dir, path), notice);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir.path().join(path))
            .expect("notice mode")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
    }

    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("old settings");
    apply_basics(&root, &load(&root).expect("settings without notice")).expect("apply settings");
    assert!(!dir.path().join(path).exists());
}

#[test]
fn publishes_the_notice_language_and_removes_it_if_the_settings_drop_it() {
    let mut settings: serde_json::Value = serde_json::from_str(SETTINGS).expect("settings");
    settings["notice_language"] = "ro".into();
    let (dir, root) = stick(&settings.to_string());
    apply_basics(&root, &load(&root).expect("settings with language")).expect("apply language");
    assert_eq!(read(&dir, "etc/ck/notice-language"), "ro\n");

    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("old settings");
    apply_basics(&root, &load(&root).expect("settings without language")).expect("apply settings");
    assert!(!dir.path().join("etc/ck/notice-language").exists());
}

#[test]
fn first_boot_keeps_the_same_private_key_without_putting_it_in_config() {
    let (dir, root) = stick(SETTINGS);
    let config_path = dir.path().join("ck-config");
    fs::create_dir_all(&config_path).expect("ckconfig");
    let enrolling = SETTINGS
        .replace(r#""schema": 1"#, r#""schema": 3"#)
        .replace(
            r#""token": "the-secret""#,
            r#""enrolment_code": "ABCD-EFGH-JKLM-NPQR-STUV""#,
        );
    fs::write(config_path.join("config.json"), &enrolling).expect("enrolment config");

    let first = load(&root).expect("first boot prepares the key");
    apply_basics(&root, &first).expect("apply basic settings");
    let again = load(&root).expect("restart reads the same key");
    assert_eq!(first.config.stick_id, again.config.stick_id);
    assert_eq!(first.config.token, again.config.token);
    assert_eq!(read(&dir, "etc/ck/config.json"), enrolling);
    assert_eq!(first.config.token.expose().len(), 43);

    let keys: Vec<_> = fs::read_dir(dir.path().join("var/lib/ck/enrolment"))
        .expect("enrolment state")
        .collect::<Result<_, _>>()
        .expect("enrolment state files");
    assert_eq!(keys.len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = keys[0]
            .metadata()
            .expect("key metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn applies_the_settings_to_the_system_files() {
    let (dir, root) = stick(SETTINGS);
    let loaded = load(&root).expect("valid settings");
    apply_basics(&root, &loaded).expect("apply");

    assert_eq!(read(&dir, "etc/ck/config.json"), SETTINGS);
    let persisted: serde_json::Value =
        serde_json::from_str(&read(&dir, "var/lib/ck/config/applied.json")).expect("applied json");
    assert_eq!(persisted["raw"], SETTINGS);
    assert_eq!(read(&dir, "etc/ck/config.sha256").trim(), loaded.sha256);
    assert_eq!(read(&dir, "etc/ck/team"), "Team A\n");
    assert_eq!(read(&dir, "etc/ck/site"), "Lab 1\n");

    let recording = read(&dir, "etc/ck/recording.conf");
    for line in [
        "MODE=standard",
        "START_DELAY=30",
        "START_AT=\"2026-11-15T09:00\"",
        "SNAPSHOT_INTERVAL=5",
    ] {
        assert!(recording.lines().any(|l| l == line), "missing {line}");
    }
    assert!(!recording.contains("UPLOAD_STICK="));

    let list = read(&dir, "etc/squid/acl_allowed_domains.txt");
    let sites: Vec<&str> = list.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(sites, [".example.org"]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for copy in ["etc/ck/config.json", "var/lib/ck/config/applied.json"] {
            let mode = fs::metadata(dir.path().join(copy))
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{copy}");
        }
    }
}

#[test]
fn recording_handoff_is_scoped_to_the_stick_only_when_opted_in() {
    let opted_in = SETTINGS.replace(
        "\"recording\": {",
        "\"recording\": {\"upload\":\"after_contest\",",
    );
    let (directory, root) = stick(&opted_in);
    let loaded = load(&root).expect("valid settings");
    apply_basics(&root, &loaded).expect("apply");
    let conf = read(&directory, "etc/ck/recording.conf");
    assert!(conf.lines().any(|line| line == "UPLOAD_STICK=03c9f556"));
}

#[test]
fn keeps_the_image_allowlist_when_no_sites_are_chosen() {
    let (dir, root) = stick(&SETTINGS.replace(r#"["example.org", ".docs.example.org"]"#, "[]"));
    let squid = dir.path().join("etc/squid");
    fs::create_dir_all(&squid).expect("squid folder");
    fs::write(
        squid.join("acl_allowed_domains.txt"),
        ".image-default.org\n",
    )
    .expect("image list");

    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert_eq!(
        read(&dir, "etc/squid/acl_allowed_domains.txt"),
        ".image-default.org\n"
    );
}

#[test]
fn refuses_missing_or_bad_settings_without_writing_anything() {
    let missing = TempDir::new().expect("temp dir");
    assert!(matches!(
        load(&Root::new(missing.path())),
        Err(Error::SettingsMissing(_))
    ));

    let (_dir, root) = stick("not json");
    assert!(matches!(load(&root), Err(Error::SettingsUnreadable(_))));

    let (dir, root) = stick(&SETTINGS.replace(r#""schema": 1"#, r#""schema": 9"#));
    let error = load(&root).expect_err("wrong schema");
    assert!(matches!(error, Error::SettingsInvalid(_)));
    assert!(!dir.path().join("etc").exists());
}

#[test]
fn keeps_the_reason_a_refused_file_for_the_desktop_to_show() {
    let dir = TempDir::new().expect("temp dir");
    write_refusal(&Root::new(dir.path()), "bad bookmark").expect("note");
    assert_eq!(
        fs::read_to_string(dir.path().join("run/ck/settings-refused")).expect("note file"),
        "bad bookmark"
    );
}

#[test]
fn lists_each_site_once_in_lowercase() {
    let sites = r#"["Example.org", ".example.org", "other.net"]"#;
    let (dir, root) = stick(&SETTINGS.replace(r#"["example.org", ".docs.example.org"]"#, sites));
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");

    let list = read(&dir, "etc/squid/acl_allowed_domains.txt");
    let sites: Vec<&str> = list.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(sites, [".example.org", ".other.net"]);
}

/// Squid does not start on a list holding a name and a wildcard covering it, whatever their order,
/// and with no organiser list saved the settings' list is all it reads.
#[test]
fn a_subdomain_listed_before_its_parent_is_left_out() {
    let sites = r#"["docs.example.org", "example.org"]"#;
    let (dir, root) = stick(&SETTINGS.replace(r#"["example.org", ".docs.example.org"]"#, sites));
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");

    let list = read(&dir, "etc/squid/acl_allowed_domains.txt");
    let sites: Vec<&str> = list.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(sites, [".example.org"]);
}

#[test]
fn refuses_team_and_site_that_are_not_one_line() {
    // JSON allows "\n" escapes, so a settings file can carry a line break inside a name.
    let with_break = SETTINGS.replace(r#""team": " Team A ""#, r#""team": "A\nB""#);
    let (_dir, root) = stick(&with_break);
    assert!(matches!(
        load(&root),
        Err(Error::SettingsInvalid(p)) if p == [Problem::IdentityTextInvalid("team")]
    ));

    let blank = SETTINGS.replace(r#""site": "Lab 1""#, r#""site": "  ""#);
    let (_dir, root) = stick(&blank);
    assert!(matches!(
        load(&root),
        Err(Error::SettingsInvalid(p)) if p == [Problem::IdentityTextInvalid("site")]
    ));
}

#[test]
fn refuses_an_oversized_settings_file() {
    let (_dir, root) = stick(&format!("{SETTINGS}{}", " ".repeat(2 * 1024 * 1024)));
    assert!(matches!(load(&root), Err(Error::SettingsTooLarge(_))));
}

#[test]
fn leaves_no_temporary_files_and_replaces_old_content() {
    let (dir, root) = stick(SETTINGS);
    let loaded = load(&root).expect("valid settings");
    // A leftover from an interrupted run must not get in the way.
    fs::create_dir_all(dir.path().join("etc/ck")).expect("folder");
    fs::write(dir.path().join("etc/ck/config.json.ck-tmp"), "old").expect("leftover");
    fs::write(dir.path().join("etc/ck/config.json"), "stale").expect("old config");

    apply_basics(&root, &loaded).expect("apply");
    apply_basics(&root, &loaded).expect("apply again");

    assert_eq!(read(&dir, "etc/ck/config.json"), SETTINGS);
    let names: Vec<String> = fs::read_dir(dir.path().join("etc/ck"))
        .expect("list")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".ck-tmp")), "{names:?}");
}

#[test]
fn the_bluetooth_block_is_written_when_asked_and_removed_when_not() {
    let blocked = SETTINGS.replace(
        r#""team": " Team A ","#,
        r#""block_bluetooth": true, "team": " Team A ","#,
    );
    let (dir, root) = stick(&blocked);
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert_eq!(
        read(&dir, "etc/ck/block-bluetooth"),
        "1
"
    );

    // The next boot has settings without the block: the old marker must not stay behind.
    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(!dir.path().join("etc/ck/block-bluetooth").exists());
}

fn with_wifi(settings_json: &str) -> String {
    settings_json.replace(
        r#""team": " Team A ","#,
        r#""wifi": {"ssid": "Venue Net", "password": "p@ss w0rd\\"}, "team": " Team A ","#,
    )
}

#[test]
fn writes_the_wifi_connection_for_networkmanager_and_keeps_the_secret_to_two_private_files() {
    let (dir, root) = stick(&with_wifi(SETTINGS));
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");

    let connection = read(
        &dir,
        "etc/NetworkManager/system-connections/ck-wifi.nmconnection",
    );
    assert!(connection.contains("ssid=Venue Net\n"));
    assert!(connection.contains("key-mgmt=wpa-psk\n"));
    // The backslash at the end of the password is doubled for the keyfile reader.
    assert!(connection.contains("psk=p@ss w0rd\\\\\n"), "{connection}");

    // Every file that holds the password must be root-only; none of the readable ones may.
    let allowed = [
        "etc/NetworkManager/system-connections/ck-wifi.nmconnection",
        "etc/ck/config.json",
        "var/lib/ck/config/applied.json",
        "ck-config/config.json",
    ];
    let mut found = Vec::new();
    collect(dir.path(), dir.path(), &mut found);
    for (relative, content) in found {
        if content.contains("w0rd") {
            assert!(
                allowed.contains(&relative.as_str()),
                "{relative} has the secret"
            );
            #[cfg(unix)]
            if relative != "ck-config/config.json" {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(dir.path().join(&relative))
                    .expect("metadata")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o077, 0, "{relative} is readable by others");
            }
        }
    }
}

fn collect(base: &std::path::Path, folder: &std::path::Path, out: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(folder).expect("folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(base, &path, out);
        } else if let Ok(text) = fs::read_to_string(&path) {
            let relative = path.strip_prefix(base).expect("inside");
            out.push((relative.to_string_lossy().replace('\\', "/"), text));
        }
    }
}

#[test]
fn a_plain_http_hub_address_does_not_refuse_the_settings() {
    let plain = SETTINGS.replace(
        r#""team": " Team A ","#,
        r#""api": {"url": "http://10.0.2.2:8088"}, "team": " Team A ","#,
    );
    let (_dir, root) = stick(&plain);
    load(&root).expect("the uplink alone refuses the address");
}

#[test]
fn the_contestant_may_add_networks_only_while_the_settings_say_so() {
    let allowed = SETTINGS.replace(
        r#""team": " Team A ","#,
        r#""allow_other_wifi": true, "team": " Team A ","#,
    );
    let (dir, root) = stick(&allowed);
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    let path = "etc/polkit-1/rules.d/50-ck-wifi-allow.rules";
    let rule = read(&dir, path);
    assert!(rule.contains("settings.modify.own"));
    assert!(!rule.contains("settings.modify.system"));

    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(
        !dir.path().join(path).exists(),
        "the permission does not stay"
    );
}

#[test]
fn an_open_network_has_no_security_section_and_a_removed_network_removes_the_file() {
    let open = SETTINGS.replace(
        r#""team": " Team A ","#,
        r#""wifi": {"ssid": "Guest"}, "team": " Team A ","#,
    );
    let (dir, root) = stick(&open);
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    let path = "etc/NetworkManager/system-connections/ck-wifi.nmconnection";
    let connection = read(&dir, path);
    assert!(connection.contains("ssid=Guest\n") && !connection.contains("wifi-security"));

    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(
        !dir.path().join(path).exists(),
        "the old network does not stay"
    );
}

#[test]
fn an_empty_or_cut_off_private_key_file_is_never_taken_as_the_token() {
    let (dir, root) = stick(SETTINGS);
    let config_path = dir.path().join("ck-config");
    fs::create_dir_all(&config_path).expect("ckconfig");
    let enrolling = SETTINGS
        .replace(r#""schema": 1"#, r#""schema": 3"#)
        .replace(
            r#""token": "the-secret""#,
            r#""enrolment_code": "ABCD-EFGH-JKLM-NPQR-STUV""#,
        );
    fs::write(config_path.join("config.json"), &enrolling).expect("enrolment config");
    load(&root).expect("first boot prepares the key");

    let key = fs::read_dir(dir.path().join("var/lib/ck/enrolment"))
        .expect("enrolment state")
        .next()
        .expect("one key")
        .expect("entry")
        .path();
    for damaged in [
        "", "
", "abc",
    ] {
        fs::write(&key, damaged).expect("damage the key");
        assert!(
            load(&root).is_err(),
            "{damaged:?} must not become the token"
        );
    }
}

#[test]
fn a_failure_part_way_never_leaves_a_hash_for_settings_that_were_not_all_applied() {
    let (dir, root) = stick(SETTINGS);
    let loaded = load(&root).expect("valid settings");
    // A folder where the allowlist belongs: replacing it with a file fails.
    fs::create_dir_all(dir.path().join("etc/squid/acl_allowed_domains.txt")).expect("block it");

    assert!(apply_basics(&root, &loaded).is_err());
    assert!(!dir.path().join("etc/ck/config.sha256").exists());
    assert!(!dir.path().join("etc/ck/config.json").exists());
}

#[test]
fn a_site_list_taken_out_of_the_settings_goes_back_to_the_images_list() {
    let (dir, root) = stick(SETTINGS);
    let list = dir.path().join("etc/squid/acl_allowed_domains.txt");
    fs::create_dir_all(list.parent().expect("parent")).expect("squid folder");
    fs::write(
        &list,
        ".image.example
",
    )
    .expect("the image's list");

    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(
        fs::read_to_string(&list)
            .expect("list")
            .contains(".example.org")
    );

    let without = SETTINGS.replace(
        r#""allowed_domains": ["example.org", ".docs.example.org"],"#,
        "",
    );
    fs::write(dir.path().join("ck-config/config.json"), without).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply again");
    assert_eq!(
        fs::read_to_string(&list).expect("list"),
        ".image.example
"
    );
}

#[test]
fn bluetooth_taken_out_of_the_settings_stays_pending_until_it_is_switched_on() {
    use ck_agent_config::{
        bluetooth_unblock_needed, bluetooth_unblock_pending, finish_bluetooth_unblock,
    };

    let blocked = SETTINGS.replace(
        r#""site": "Lab 1","#,
        r#""site": "Lab 1", "block_bluetooth": true,"#,
    );
    let (dir, root) = stick(&blocked);
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(!bluetooth_unblock_pending(&root));
    assert!(
        !bluetooth_unblock_needed(&root)
            || fs::read_to_string(dir.path().join("etc/ck/block-bluetooth")).is_ok()
    );

    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(bluetooth_unblock_pending(&root));
    // A boot where rfkill failed leaves it pending; running apply again does not lose it.
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(bluetooth_unblock_pending(&root));

    finish_bluetooth_unblock(&root).expect("done");
    assert!(!bluetooth_unblock_pending(&root));
}

#[test]
fn bluetooth_is_still_switched_on_when_the_file_writes_stopped_before_the_marker() {
    use ck_agent_config::bluetooth_unblock_needed;

    let blocked = SETTINGS.replace(
        r#""site": "Lab 1","#,
        r#""site": "Lab 1", "block_bluetooth": true,"#,
    );
    let (dir, root) = stick(&blocked);
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");

    // The next settings no longer block it, but a file in the way stops apply_basics at the team file.
    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    fs::remove_file(dir.path().join("etc/ck/team")).expect("the team file");
    fs::create_dir_all(dir.path().join("etc/ck/team")).expect("block the team file");
    assert!(apply_basics(&root, &load(&root).expect("valid settings")).is_err());
    assert!(bluetooth_unblock_needed(&root));
}

#[test]
fn a_site_list_the_image_never_had_is_removed_again_with_the_setting() {
    let (dir, root) = stick(SETTINGS);
    let list = dir.path().join("etc/squid/acl_allowed_domains.txt");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(list.exists());

    let without = SETTINGS.replace(
        r#""allowed_domains": ["example.org", ".docs.example.org"],"#,
        "",
    );
    fs::write(dir.path().join("ck-config/config.json"), without).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply again");
    assert!(!list.exists());
}

#[test]
fn recording_never_starts_before_the_privacy_notice_can_be_on_screen() {
    let (dir, root) = stick(&SETTINGS.replace("\"start_delay_s\": 30", "\"start_delay_s\": 0"));
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    let recording = read(&dir, "etc/ck/recording.conf");
    assert!(
        recording.lines().any(|l| l == "START_DELAY=30"),
        "{recording}"
    );
}

fn wifi_file(wifi_json: &str) -> String {
    let settings = SETTINGS.replace(
        r#""team": " Team A ","#,
        &format!(r#""wifi": {wifi_json}, "team": " Team A ","#),
    );
    let (dir, root) = stick(&settings);
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    read(
        &dir,
        "etc/NetworkManager/system-connections/ck-wifi.nmconnection",
    )
}

#[test]
fn wifi_security_and_hidden_choose_the_keyfile_lines() {
    let sae = wifi_file(
        r#"{"ssid": "A", "password": "password1", "security": "wpa3_sae", "hidden": true}"#,
    );
    assert!(
        sae.contains(
            "key-mgmt=sae
"
        ) && sae.contains(
            "
hidden=true
"
        )
    );
    let open = wifi_file(r#"{"ssid": "B", "security": "open"}"#);
    assert!(!open.contains("wifi-security") && !open.contains("hidden"));
    // An old file without the new fields keeps the old profile.
    let old = wifi_file(r#"{"ssid": "C", "password": "password1"}"#);
    assert!(
        old.contains(
            "key-mgmt=wpa-psk
"
        ) && !old.contains("hidden")
    );
}

#[test]
fn a_secured_wifi_without_a_password_is_refused() {
    let settings = SETTINGS.replace(
        r#""team": " Team A ","#,
        r#""wifi": {"ssid": "A", "security": "wpa_psk"}, "team": " Team A ","#,
    );
    let (_dir, root) = stick(&settings);
    assert!(matches!(
        load(&root),
        Err(Error::SettingsInvalid(p)) if p.contains(&Problem::WifiPasswordMissing)
    ));
}

fn override_file(dir: &TempDir, name: &str, content: &str) {
    let folder = dir.path().join("var/lib/ck/overrides");
    fs::create_dir_all(&folder).expect("overrides folder");
    fs::write(folder.join(name), content).expect("override");
}

#[test]
fn the_admins_bluetooth_choice_beats_the_signed_settings_and_a_bad_file_changes_nothing() {
    use ck_agent_config::block_bluetooth_wanted;

    let (dir, root) = stick(SETTINGS);
    assert!(!block_bluetooth_wanted(&root, false));
    assert!(block_bluetooth_wanted(&root, true));

    override_file(&dir, "block_bluetooth", "true\n");
    assert!(block_bluetooth_wanted(&root, false));
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    assert!(dir.path().join("etc/ck/block-bluetooth").exists());

    override_file(&dir, "block_bluetooth", "false\n");
    assert!(!block_bluetooth_wanted(&root, true));

    // Anything else is no choice: a hostile or half-written file must not decide.
    for junk in ["", "1", "TRUE", "true false", "\0"] {
        override_file(&dir, "block_bluetooth", junk);
        assert!(block_bluetooth_wanted(&root, true), "{junk:?}");
        assert!(!block_bluetooth_wanted(&root, false), "{junk:?}");
    }
}

#[test]
fn the_admins_wifi_connection_and_markers_survive_apply_with_and_without_signed_wifi() {
    let (dir, root) = stick(&with_wifi(SETTINGS));
    let local = "etc/NetworkManager/system-connections/ck-wifi-local.nmconnection";
    fs::create_dir_all(dir.path().join("etc/NetworkManager/system-connections")).expect("folder");
    fs::write(dir.path().join(local), "keep me").expect("local connection");
    override_file(&dir, "wifi", "true\n");

    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply");
    fs::write(dir.path().join("ck-config/config.json"), SETTINGS).expect("settings");
    apply_basics(&root, &load(&root).expect("valid settings")).expect("apply again");

    assert_eq!(read(&dir, local), "keep me");
    assert!(dir.path().join("var/lib/ck/overrides/wifi").exists());
}

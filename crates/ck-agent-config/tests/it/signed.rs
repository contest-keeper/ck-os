//! An image that carries public keys only takes settings the Hub signed. A refused file is ignored:
//! the stick keeps the last settings it verified and says so.

use std::fs;

use ck_agent_config::{
    Error, Root, Trust, applied_sites_sha256, apply_allowed_sites, apply_basics, apply_docs,
    apply_replacement, apply_saved_replacement, clear_docs_ready, firewall, load, load_for_boot,
    write_trust,
};
use ck_crypto::ConfigSigningKey;
use ck_protocol::allowed_sites_sha256;
use tempfile::TempDir;

const SETTINGS: &str = r#"{
    "schema": 2,
    "stick_id": "03c9f556",
    "created_at": "2026-11-10T15:22",
    "token": "the-secret",
    "team": "Team A",
    "site": "Lab 1",
    "allowed_domains": ["example.org"]
}"#;

const OTHER_STICK: &str = r#"{
    "schema": 2,
    "stick_id": "aaaa1111",
    "created_at": "2026-11-10T15:22",
    "token": "another-secret",
    "team": "Practice",
    "site": "Lab 1",
    "allowed_domains": ["example.org", "open.example.net"]
}"#;

struct Stick {
    dir: TempDir,
    root: Root,
}

impl Stick {
    /// A stick whose image trusts `keys`; none means an image with no key list.
    fn new(keys: &[&ConfigSigningKey]) -> Self {
        let dir = TempDir::new().expect("temp dir");
        fs::create_dir_all(dir.path().join("ck-config")).expect("ckconfig");
        fs::create_dir_all(dir.path().join("etc/ck")).expect("etc");
        if !keys.is_empty() {
            let list: Vec<String> = keys
                .iter()
                .map(|key| key.verifying_key().to_base64())
                .collect();
            fs::write(
                dir.path().join("etc/ck/config-public-keys"),
                format!("# trusted\n{}\n", list.join("\n")),
            )
            .expect("keys");
        }
        let root = Root::new(dir.path());
        Self { dir, root }
    }

    fn path(&self, relative: &str) -> std::path::PathBuf {
        self.dir.path().join(relative)
    }

    fn put(&self, settings: &str) {
        fs::write(self.path("ck-config/config.json"), settings).expect("settings");
    }

    fn put_signed(&self, key: &ConfigSigningKey, settings: &str) {
        self.put(settings);
        fs::write(
            self.path("ck-config/config.json.sig"),
            key.sign(settings.as_bytes()).to_file_text(),
        )
        .expect("signature");
    }

    /// What one boot does: read the settings for it and apply them.
    fn boot(&self) -> Result<ck_agent_config::Booted, Error> {
        let booted = load_for_boot(&self.root)?;
        apply_basics(&self.root, &booted.loaded).expect("apply");
        write_trust(&self.root, &booted.trust).expect("trust");
        Ok(booted)
    }

    fn marker(&self) -> String {
        fs::read_to_string(self.path("etc/ck/config.trust")).expect("trust marker")
    }

    fn allowlist(&self) -> String {
        fs::read_to_string(self.path("etc/squid/acl_allowed_domains.txt")).expect("allowlist")
    }
}

fn rejected(result: &Result<ck_agent_config::Booted, Error>) -> bool {
    matches!(result, Err(Error::SettingsRejected { .. }))
}

#[test]
fn settings_signed_by_a_trusted_key_are_applied_and_reported_verified() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    let booted = stick.boot().expect("verified settings");
    assert_eq!(booted.trust, Trust::Verified);
    assert!(booted.loaded.verified);
    assert_eq!(stick.marker(), "verified\n");
    assert!(stick.allowlist().contains(".example.org"));
}

#[test]
fn only_the_signed_archive_is_published_and_a_changed_cache_is_rebuilt() {
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    let data = b"notes";
    header.set_mode(0o644);
    header.set_size(data.len() as u64);
    tar.append_data(&mut header, "Notes.txt", data.as_slice())
        .unwrap();
    let packed = zstd::stream::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
    let mut settings: serde_json::Value = serde_json::from_str(SETTINGS).unwrap();
    let digest = ck_crypto::sha256_hex(&packed);
    settings["files"] = serde_json::json!([{
        "name": "notes.tar.zst", "target": "docs", "stored": "file-1",
        "size": packed.len(), "sha256": digest,
    }]);
    settings["docs"] = serde_json::json!([{
        "name": "notes", "file": "notes.tar.zst", "size": packed.len(), "sha256": digest,
    }]);
    let settings = settings.to_string();
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, &settings);
    let archive = stick.path("ck-config/file-1");
    let marker = stick.path("run/ck/docs-ready");
    let published = stick.path("var/lib/ck/docs/current/notes/Notes.txt");
    let booted = load_for_boot(&stick.root).expect("signed settings");
    fs::write(&archive, &packed[..packed.len() - 1]).unwrap();
    assert!(apply_docs(&stick.root, &booted.loaded).is_err());
    assert!(!marker.exists());
    let mut changed = packed.clone();
    changed[0] ^= 1;
    fs::write(&archive, changed).unwrap();
    assert!(apply_docs(&stick.root, &booted.loaded).is_err());
    assert!(!marker.exists());
    fs::write(&archive, &packed).unwrap();
    apply_docs(&stick.root, &booted.loaded).expect("build verified library");
    assert_eq!(fs::read(&marker).unwrap(), b"1\n");
    assert_eq!(fs::read(&published).unwrap(), data);
    fs::write(&published, b"other").unwrap();
    clear_docs_ready(&stick.root).unwrap();
    apply_docs(&stick.root, &booted.loaded).expect("rebuild the unused cache");
    assert_eq!(fs::read(&published).unwrap(), data);
    assert_eq!(fs::read(&marker).unwrap(), b"1\n");

    let unsigned = Stick::new(&[]);
    unsigned.put(&settings);
    let booted = load_for_boot(&unsigned.root).expect("development settings");
    apply_docs(&unsigned.root, &booted.loaded).expect("ignore its docs");
    assert!(!unsigned.path("run/ck/docs-ready").exists());
}

#[test]
fn the_docs_cache_is_cleared_when_docs_are_removed_or_unsigned() {
    let key = ConfigSigningKey::generate();
    for signed in [true, false] {
        let keys = if signed { vec![&key] } else { vec![] };
        let stick = Stick::new(&keys);
        let store = stick.path("var/lib/ck/docs");
        let seed = |stick: &Stick| {
            fs::create_dir_all(stick.path("var/lib/ck/docs/current/notes")).unwrap();
            fs::create_dir_all(stick.path("var/lib/ck/docs/staging")).unwrap();
            fs::write(stick.path("var/lib/ck/docs/current/notes/a.txt"), b"x").unwrap();
        };
        // A stick that never had a cache is fine.
        if signed {
            stick.put_signed(&key, SETTINGS);
        } else {
            stick.put(SETTINGS);
        }
        let booted = load_for_boot(&stick.root).expect("settings");
        apply_docs(&stick.root, &booted.loaded).expect("nothing to clear");
        seed(&stick);
        apply_docs(&stick.root, &booted.loaded).expect("clear the cache");
        assert!(!store.join("current").exists());
        assert!(!store.join("staging").exists());
        assert!(store.exists());
    }
}

#[test]
fn an_edited_file_is_refused_and_the_last_verified_settings_stay() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");

    // Someone adds a site on another PC; the old signature is still next to the file.
    let edited = SETTINGS.replace(
        r#"["example.org"]"#,
        r#"["example.org", "cheat.example.net"]"#,
    );
    stick.put(&edited);
    let booted = stick
        .boot()
        .expect("the stick goes on with what it verified");
    let Trust::Rejected(sha256) = &booted.trust else {
        panic!("the edited file must be reported: {:?}", booted.trust);
    };
    assert_eq!(sha256, &ck_crypto::sha256_hex(edited.as_bytes()));
    assert_eq!(booted.loaded.raw, SETTINGS.as_bytes());
    assert_eq!(stick.marker(), format!("rejected {sha256}\n"));
    assert!(!stick.allowlist().contains("cheat"));
    // The hash the stick reports is the verified file's, not the edited one's.
    let reported = fs::read_to_string(stick.path("etc/ck/config.sha256")).expect("hash");
    assert_eq!(reported.trim(), ck_crypto::sha256_hex(SETTINGS.as_bytes()));
}

#[test]
fn a_first_boot_with_a_refused_file_has_nothing_to_fall_back_on() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.put(&SETTINGS.replace("Team A", "Team B"));
    assert!(rejected(&load_for_boot(&stick.root)));
    assert!(matches!(
        load(&stick.root),
        Err(Error::SettingsRejected { .. })
    ));
    // Nothing from the refused file reached the system.
    assert!(!stick.path("etc/ck/config.json").exists());
}

#[test]
fn an_unsigned_file_and_a_file_signed_with_another_key_are_refused() {
    let trusted = ConfigSigningKey::generate();
    let stranger = ConfigSigningKey::generate();
    let stick = Stick::new(&[&trusted]);

    stick.put(SETTINGS);
    let error = load(&stick.root).expect_err("unsigned is refused");
    assert!(error.to_string().contains("not signed"), "{error}");

    stick.put_signed(&stranger, SETTINGS);
    let error = load(&stick.root).expect_err("another key is refused");
    assert!(
        error.to_string().contains("key this image does not know"),
        "{error}"
    );

    // A signature file that is not a signature is refused too.
    fs::write(stick.path("ck-config/config.json.sig"), "garbage").expect("signature");
    assert!(load(&stick.root).is_err());
}

#[test]
fn deleting_the_file_does_not_let_the_unsigned_legacy_copy_take_over() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    fs::create_dir_all(stick.path("boot/efi/ck")).expect("efi");
    fs::write(
        stick.path("boot/efi/ck/config.json"),
        SETTINGS.replace(r#""schema": 2"#, r#""schema": 1"#),
    )
    .expect("legacy settings");
    // There is no file on CKCONFIG at all.
    assert!(matches!(load(&stick.root), Err(Error::SettingsMissing(_))));
    assert!(matches!(
        load_for_boot(&stick.root),
        Err(Error::SettingsMissing(_))
    ));
}

#[test]
fn a_deleted_settings_file_keeps_the_last_verified_settings_and_is_reported_missing() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");
    fs::remove_file(stick.path("ck-config/config.json")).expect("delete the settings");
    fs::remove_file(stick.path("ck-config/config.json.sig")).expect("delete the signature");

    // The boot-time steps still run from what was verified, and the Hub is told the file was not there.
    let booted = stick.boot().expect("the stick keeps its settings");
    assert_eq!(booted.trust, Trust::Missing);
    assert_eq!(booted.loaded.raw, SETTINGS.as_bytes());
    assert!(stick.allowlist().contains("example.org"));
    assert_eq!(stick.marker(), "missing\n");
}

#[test]
fn an_image_without_keys_takes_unsigned_settings_as_before() {
    let stick = Stick::new(&[]);
    stick.put(SETTINGS);
    let booted = stick.boot().expect("unchecked settings");
    assert_eq!(booted.trust, Trust::Unchecked);
    assert!(!booted.loaded.verified);
    assert_eq!(stick.marker(), "unchecked\n");

    // The legacy copy on the EFI partition is not read, with or without keys.
    let legacy = Stick::new(&[]);
    fs::remove_dir_all(legacy.path("ck-config")).expect("no ckconfig");
    fs::create_dir_all(legacy.path("boot/efi/ck")).expect("efi");
    fs::write(
        legacy.path("boot/efi/ck/config.json"),
        SETTINGS.replace(r#""schema": 2"#, r#""schema": 1"#),
    )
    .expect("legacy settings");
    assert!(matches!(load(&legacy.root), Err(Error::SettingsMissing(_))));
}

#[test]
fn a_signed_file_of_another_stick_is_refused_once_the_stick_is_set_up() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");

    // A practice stick's settings are validly signed, but they are not this stick's.
    stick.put_signed(&key, OTHER_STICK);
    let booted = stick.boot().expect("the stick keeps its own settings");
    assert!(matches!(booted.trust, Trust::Rejected(_)));
    assert_eq!(booted.loaded.raw, SETTINGS.as_bytes());
    assert!(!stick.allowlist().contains("open.example.net"));

    // The same stick with new signed settings is taken.
    let changed = SETTINGS.replace(
        r#"["example.org"]"#,
        r#"["example.org", "new.example.net"]"#,
    );
    stick.put_signed(&key, &changed);
    let booted = stick.boot().expect("new settings of this stick");
    assert_eq!(booted.trust, Trust::Verified);
    assert!(stick.allowlist().contains("new.example.net"));
}

#[test]
fn an_older_signed_file_of_this_stick_is_refused() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    let newer = SETTINGS.replace("2026-11-10T15:22", "2026-11-12T09:00");
    stick.put_signed(&key, &newer);
    stick.boot().expect("the first boot");

    // A validly signed file the organiser replaced earlier: putting it back must not undo the newer settings.
    stick.put_signed(&key, SETTINGS);
    let booted = stick.boot().expect("the stick keeps the newer settings");
    assert!(matches!(booted.trust, Trust::Rejected(_)));
    assert_eq!(booted.loaded.raw, newer.as_bytes());

    // The same time (a file saved again) and a later one are taken.
    stick.put_signed(&key, &newer.replace("example.org", "again.example.net"));
    assert_eq!(stick.boot().expect("same time").trust, Trust::Verified);
}

#[test]
fn a_damaged_key_list_trusts_nothing() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    fs::write(stick.path("etc/ck/config-public-keys"), "not a key\n").expect("keys");
    assert!(matches!(
        load(&stick.root),
        Err(Error::SettingsRejected { .. })
    ));
}

#[test]
fn a_key_that_replaces_another_keeps_old_sticks_working_while_both_are_listed() {
    let (old, new) = (ConfigSigningKey::generate(), ConfigSigningKey::generate());
    let stick = Stick::new(&[&old, &new]);
    for key in [&old, &new] {
        stick.put_signed(key, SETTINGS);
        assert!(load(&stick.root).is_ok());
    }
}

#[test]
fn nothing_of_a_refused_first_boot_enrolment_file_reaches_the_system() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    let enrolling = SETTINGS
        .replace(r#""schema": 2"#, r#""schema": 3"#)
        .replace(
            r#""token": "the-secret""#,
            r#""enrolment_code": "ABCD-EFGH-JKLM-NPQR-STUV""#,
        );
    stick.put_signed(&key, &enrolling);
    stick.put(&enrolling.replace("Team A", "Team B"));
    assert!(matches!(
        load(&stick.root),
        Err(Error::SettingsRejected { .. })
    ));
    // No local key was made for the refused file.
    assert!(!stick.path("var/lib/ck/enrolment").exists());
}

#[test]
fn a_settings_file_that_is_too_large_is_refused_and_reported() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");

    // Two files with the same first megabyte must not get the same reported digest.
    let big = " ".repeat(1024 * 1024 + 4096);
    stick.put(&big);
    let booted = stick.boot().expect("the last verified settings stay");
    let Trust::Rejected(first) = booted.trust else {
        panic!("the file must be refused");
    };
    stick.put(&format!("{big}x"));
    let Trust::Rejected(second) = stick.boot().expect("still the last verified").trust else {
        panic!("the file must be refused");
    };
    assert_ne!(first, second);
    assert!(stick.marker().starts_with("rejected "));
    assert!(stick.allowlist().contains("example.org"));
}

#[test]
fn a_damaged_copy_of_the_last_settings_is_no_last_good_instead_of_a_failure() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");
    fs::write(stick.path("var/lib/ck/config/applied.json"), b"{ not json")
        .expect("damage the persistent copy");
    fs::write(stick.path("etc/ck/config.json"), b"{ not json").expect("damage the copy");
    stick.put(OTHER_STICK); // no longer matches its signature: refused, and the copy is no use either
    assert!(rejected(&stick.boot()));
}

#[test]
fn the_saved_allowed_sites_are_applied_at_boot_without_a_hub() {
    let stick = Stick::new(&[]);
    stick.put(SETTINGS);
    fs::create_dir_all(stick.path("var/lib/ck/sites")).expect("folder");
    fs::write(
        stick.path("var/lib/ck/sites/allowed.json"),
        r#"["*.judge.example.net","docs.example.org"]"#,
    )
    .expect("saved list");
    let booted = stick.boot().expect("boot");
    let list = stick.allowlist();
    assert!(list.contains("\n.example.org\n"), "{list}");
    assert!(list.contains("\n.judge.example.net\n"), "{list}");
    // Covered by the settings' own wildcard: listing both would stop the proxy.
    assert!(!list.contains("docs.example.org"), "{list}");
    assert_eq!(
        applied_sites_sha256(&stick.root, &booted.loaded.config.settings),
        allowed_sites_sha256(&[
            "docs.example.org".to_owned(),
            "*.judge.example.net".to_owned()
        ])
    );

    // A damaged or hostile saved list reaches nothing, and the stick says it has none.
    for bad in ["{", r#"["*.com"]"#] {
        fs::write(stick.path("var/lib/ck/sites/allowed.json"), bad).expect("damage");
        stick.boot().expect("boot");
        assert!(!stick.allowlist().contains("judge"));
        assert_eq!(
            applied_sites_sha256(&stick.root, &booted.loaded.config.settings),
            allowed_sites_sha256(&[])
        );
    }
}

#[test]
fn the_sites_go_on_top_of_the_images_list_and_leave_it_as_it_was_when_cleared() {
    let stick = Stick::new(&[]);
    stick.put(&SETTINGS.replace(r#"["example.org"]"#, "[]"));
    let list = stick.path("etc/squid/acl_allowed_domains.txt");
    fs::create_dir_all(list.parent().expect("parent")).expect("squid folder");
    fs::write(&list, ".image.example.org\n").expect("the image's list");
    let settings = stick.boot().expect("boot").loaded.config.settings;
    let hash = allowed_sites_sha256;
    assert_eq!(applied_sites_sha256(&stick.root, &settings), hash(&[]));

    let sites = ["judge.example.net".to_owned()];
    apply_allowed_sites(&stick.root, &settings, &sites, &|| Ok(())).expect("applied");
    assert!(stick.allowlist().contains(".image.example.org\n"));
    assert!(stick.allowlist().contains("judge.example.net\n"));
    assert_eq!(applied_sites_sha256(&stick.root, &settings), hash(&sites));
    // The same list again reloads again: the file alone does not show that the proxy read it.
    let reloads = std::cell::Cell::new(0);
    let reload = || {
        reloads.set(reloads.get() + 1);
        Ok(())
    };
    apply_allowed_sites(&stick.root, &settings, &sites, &reload).expect("same");
    assert_eq!(reloads.get(), 1);

    // A reload that fails keeps the old list, and the old hash.
    let before = stick.allowlist();
    let other = ["other.example.net".to_owned()];
    apply_allowed_sites(&stick.root, &settings, &other, &|| Err("bad".to_owned()))
        .expect_err("the reload failed");
    assert_eq!(stick.allowlist(), before);
    assert_eq!(applied_sites_sha256(&stick.root, &settings), hash(&sites));

    // A file that does not hold the saved list is not reported as applied.
    fs::write(&list, ".image.example.org\n").expect("overwrite");
    assert_eq!(applied_sites_sha256(&stick.root, &settings), "0".repeat(64));
    stick.boot().expect("boot");
    assert_eq!(applied_sites_sha256(&stick.root, &settings), hash(&sites));

    apply_allowed_sites(&stick.root, &settings, &[], &|| Ok(())).expect("cleared");
    assert_eq!(stick.allowlist(), ".image.example.org\n");
    assert_eq!(applied_sites_sha256(&stick.root, &settings), hash(&[]));
}

#[test]
fn settings_listing_a_name_before_its_parent_give_a_list_the_proxy_takes() {
    let stick = Stick::new(&[]);
    stick.put(&SETTINGS.replace(
        r#"["example.org"]"#,
        r#"["docs.example.org", "Example.org"]"#,
    ));
    let settings = stick.boot().expect("boot").loaded.config.settings;
    let sites = ["judge.example.net".to_owned()];
    apply_allowed_sites(&stick.root, &settings, &sites, &|| Ok(())).expect("applied");
    apply_allowed_sites(&stick.root, &settings, &[], &|| Ok(())).expect("cleared");
    let list = stick.allowlist();
    let domains: Vec<&str> = list.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(domains, [".example.org"]);
}

#[test]
fn a_replacing_list_wins_over_everything_until_it_is_reset() {
    let stick = Stick::new(&[]);
    stick.put(SETTINGS);
    fs::create_dir_all(stick.path("etc/squid")).expect("squid folder");
    fs::write(
        stick.path("etc/squid/acl_allowed_domains.txt"),
        ".image.example.org
",
    )
    .expect("the image's list");
    let settings = stick.boot().expect("boot").loaded.config.settings;
    let report = || firewall(&stick.root, &settings).expect("a stick with a proxy");
    let own = report();
    assert_eq!(own.replaced_sha256, None);
    assert_eq!(own.allowed, Some(vec!["*.example.org".to_owned()]));
    let own_list = stick.allowlist();

    // Saving the reported list unchanged allows exactly what was allowed before.
    let same = own.allowed.expect("reported");
    apply_replacement(&stick.root, &settings, Some(&same), &|| Ok(())).expect("replaced");
    assert_eq!(stick.allowlist(), own_list);
    assert_eq!(report().replaced_sha256, Some(allowed_sites_sha256(&same)));

    // The replacement drops the settings' site, and the added list does not come on top of it.
    let only = ["judge.example.net".to_owned()];
    apply_replacement(&stick.root, &settings, Some(&only), &|| Ok(())).expect("replaced");
    let added = ["added.example.net".to_owned()];
    apply_allowed_sites(&stick.root, &settings, &added, &|| Ok(())).expect("kept, unused");
    assert_eq!(
        applied_sites_sha256(&stick.root, &settings),
        allowed_sites_sha256(&added)
    );
    stick.boot().expect("boot");
    assert_eq!(report().allowed, Some(only.to_vec()));

    // A reload that fails keeps the list in force, for a replace and for a reset.
    let before = stick.allowlist();
    let fail = || Err("bad".to_owned());
    apply_replacement(&stick.root, &settings, Some(&added), &fail).expect_err("reload");
    apply_replacement(&stick.root, &settings, None, &fail).expect_err("reload");
    assert_eq!(stick.allowlist(), before);
    assert_eq!(report().replaced_sha256, Some(allowed_sites_sha256(&only)));

    // The proxy took the new list and the save failed. When the old list cannot be loaded back
    // even on a second try, the proxy is left without a list, not with the refused one; when the
    // second try works, the old list stays.
    let saved = stick.path("var/lib/ck/sites/replaced.json");
    fs::create_dir(&saved).ok();
    let squid = stick.path("etc/squid/acl_allowed_domains.txt");
    for (works_again, reloads_made) in [(true, 3), (false, 4)] {
        let kept = stick.allowlist();
        let reloads = std::cell::Cell::new(0);
        let flaky = || {
            reloads.set(reloads.get() + 1);
            match reloads.get() {
                1 => Ok(()),
                3 if works_again => Ok(()),
                _ => Err("bad".to_owned()),
            }
        };
        let _ = fs::remove_file(&saved);
        fs::create_dir(&saved).expect("a folder where the file goes");
        apply_replacement(&stick.root, &settings, Some(&added), &flaky).expect_err("save");
        assert_eq!(reloads.get(), reloads_made);
        assert_eq!(squid.exists(), works_again);
        if works_again {
            assert_eq!(stick.allowlist(), kept);
        }
        fs::remove_dir(&saved).expect("folder");
    }

    // An empty list blocks everything; it is not "no list".
    apply_replacement(&stick.root, &settings, Some(&[]), &|| Ok(())).expect("blocked");
    assert_eq!(report().allowed, Some(Vec::new()));
    stick.boot().expect("boot");
    assert_eq!(report().allowed, Some(Vec::new()));

    // A damaged or hostile saved list blocks everything too, and is not reported as applied.
    for bad in [
        "{",
        r#"["*.com"]"#,
        r#"["a.org
.com"]"#,
    ] {
        fs::write(stick.path("var/lib/ck/sites/replaced.json"), bad).expect("damage");
        stick.boot().expect("boot");
        assert_eq!(report().allowed, Some(Vec::new()), "{bad}");
        assert_eq!(report().replaced_sha256, Some("0".repeat(64)), "{bad}");
    }
    // It holds before the settings are read, whatever they turn out to be.
    fs::write(
        stick.path("etc/squid/acl_allowed_domains.txt"),
        ".image.example.org
",
    )
    .expect("the image's list again");
    apply_saved_replacement(&stick.root).expect("early");
    assert_eq!(report().allowed, Some(Vec::new()));

    // Reset: the settings' own list again, with the added one on top.
    apply_replacement(&stick.root, &settings, None, &|| Ok(())).expect("reset");
    assert_eq!(report().replaced_sha256, None);
    assert_eq!(
        report().allowed,
        Some(vec![
            "*.example.org".to_owned(),
            "added.example.net".to_owned()
        ])
    );
}

#[test]
fn a_list_too_long_for_a_heartbeat_is_left_out_whole() {
    let stick = Stick::new(&[]);
    stick.put(SETTINGS);
    let settings = stick.boot().expect("boot").loaded.config.settings;
    let names: Vec<String> = (0..201).map(|i| format!("a{i}.example.org")).collect();
    let long = names.join(
        "
",
    );
    fs::write(stick.path("etc/squid/acl_allowed_domains.txt"), long).expect("long list");
    assert_eq!(
        firewall(&stick.root, &settings).expect("proxy").allowed,
        None
    );
}

#[test]
fn a_replacing_list_that_cannot_be_written_leaves_no_longer_one_behind() {
    let stick = Stick::new(&[]);
    fs::create_dir_all(stick.path("etc/squid")).expect("squid folder");
    fs::create_dir_all(stick.path("var/lib/ck/sites")).expect("sites folder");
    let live = stick.path("etc/squid/acl_allowed_domains.txt");
    fs::write(&live, ".image.example.org").expect("the image's list");
    fs::write(stick.path("var/lib/ck/sites/replaced.json"), "[]").expect("saved");
    // A folder where the new file is first written.
    fs::create_dir(stick.path("etc/squid/acl_allowed_domains.txt.ck-tmp")).expect("blocker");
    assert!(apply_saved_replacement(&stick.root).is_err());
    assert!(!live.exists());

    // The same when the image's list cannot be copied first: it is moved there instead.
    fs::remove_file(stick.path("etc/squid/acl_allowed_domains.txt.ck-image")).expect("copy");
    fs::write(&live, ".image.example.org").expect("the image's list");
    fs::create_dir(stick.path("etc/squid/acl_allowed_domains.txt.ck-image.ck-tmp"))
        .expect("blocker");
    assert!(apply_saved_replacement(&stick.root).is_err());
    assert!(!live.exists());
    let copy = stick.path("etc/squid/acl_allowed_domains.txt.ck-image");
    assert_eq!(
        fs::read_to_string(&copy).expect("kept"),
        ".image.example.org"
    );

    // An image without a list of its own never gets one from what the Hub sent.
    fs::remove_file(&copy).expect("copy");
    let marker = stick.path("etc/squid/acl_allowed_domains.txt.ck-image-absent");
    fs::write(marker, "absent").expect("marker");
    fs::write(&live, ".sent.example.org").expect("a generated list");
    assert!(apply_saved_replacement(&stick.root).is_err());
    assert!(!live.exists() && !copy.exists());
}

#[test]
fn a_deleted_settings_file_and_a_damaged_applied_copy_leave_nothing_to_boot_from() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");
    fs::remove_file(stick.path("ck-config/config.json")).expect("delete the settings");
    fs::remove_file(stick.path("ck-config/config.json.sig")).expect("delete the signature");
    fs::write(stick.path("var/lib/ck/config/applied.json"), "not settings")
        .expect("damage the persistent applied copy");
    fs::write(stick.path("etc/ck/config.json"), "not settings").expect("damage the applied copy");

    assert!(matches!(
        load_for_boot(&stick.root),
        Err(Error::SettingsMissing(_))
    ));
    // The caller then records "missing", so the marker cannot keep saying "verified".
    assert_eq!(stick.marker(), "verified\n");
    ck_agent_config::mark_missing_if_recorded(&stick.root).expect("mark");
    assert_eq!(stick.marker(), "missing\n");
}

#[test]
fn persistent_applied_copy_survives_etc_wipe_and_legacy_etc_copy_still_works() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    stick.put_signed(&key, SETTINGS);
    stick.boot().expect("the first boot");

    // Simulate a read-only / dm-verity reboot where `/etc/ck` tmpfs is gone while `/var` persists.
    fs::remove_file(stick.path("etc/ck/config.json")).expect("wipe ephemeral etc copy");
    stick.put_signed(&key, OTHER_STICK);
    let booted = stick
        .boot()
        .expect("fallback to persistent copy on rejection");
    assert!(matches!(booted.trust, Trust::Rejected(_)));
    assert_eq!(booted.loaded.config.stick_id.as_str(), "03c9f556");

    fs::remove_file(stick.path("ck-config/config.json")).expect("delete settings");
    fs::remove_file(stick.path("ck-config/config.json.sig")).expect("delete sig");
    let booted = stick.boot().expect("fallback to persistent copy");
    assert_eq!(booted.trust, Trust::Missing);
    assert!(booted.loaded.verified);
    assert_eq!(booted.loaded.config.stick_id.as_str(), "03c9f556");

    // Offline tampering with `applied.json` on CKSTATE (invalid signature or missing signature) is
    // rejected for fallback AND prevents another stick's signed settings from initializing as new.
    let mut envelope: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(stick.path("var/lib/ck/config/applied.json")).expect("applied"),
    )
    .expect("json");
    envelope["raw"] = serde_json::Value::String(SETTINGS.replace(r#""Lab 1""#, r#""Forged Lab""#));
    fs::write(
        stick.path("var/lib/ck/config/applied.json"),
        serde_json::to_vec(&envelope).expect("encode"),
    )
    .expect("tamper applied");
    assert!(matches!(
        load_for_boot(&stick.root),
        Err(Error::SettingsMissing(_))
    ));
    stick.put_signed(&key, OTHER_STICK);
    assert!(rejected(&load_for_boot(&stick.root)));

    // Stripping the detached signature from the persistent envelope also invalidates it without
    // treating the stick as uninitialized.
    envelope["raw"] = serde_json::Value::String(SETTINGS.to_owned());
    envelope["signature"] = serde_json::Value::Null;
    fs::write(
        stick.path("var/lib/ck/config/applied.json"),
        serde_json::to_vec(&envelope).expect("encode"),
    )
    .expect("strip signature");
    assert!(rejected(&load_for_boot(&stick.root)));
    fs::remove_file(stick.path("ck-config/config.json")).expect("delete settings");
    fs::remove_file(stick.path("ck-config/config.json.sig")).expect("delete sig");
    assert!(matches!(
        load_for_boot(&stick.root),
        Err(Error::SettingsMissing(_))
    ));

    // Legacy fallback: when `/var/lib/ck/config/applied.json` is absent on a trusted image,
    // `/etc/ck/config.json` still enforces `same_stick` against another stick's signed settings,
    // while `load_last_good` refuses to apply an unsigned legacy copy without a Hub signature.
    let legacy = Stick::new(&[&key]);
    legacy.put_signed(&key, SETTINGS);
    legacy.boot().expect("apply signed settings");
    fs::remove_file(legacy.path("var/lib/ck/config/applied.json")).expect("remove persistent copy");
    legacy.put_signed(&key, OTHER_STICK);
    assert!(matches!(
        load(&legacy.root),
        Err(Error::SettingsRejected { .. })
    ));
    fs::remove_file(legacy.path("ck-config/config.json")).expect("delete settings");
    fs::remove_file(legacy.path("ck-config/config.json.sig")).expect("delete sig");
    assert!(matches!(
        load_for_boot(&legacy.root),
        Err(Error::SettingsMissing(_))
    ));

    // Legacy fallback works when the image carries no trusted key list (unsigned-dev).
    let unchecked = Stick::new(&[]);
    unchecked.put(SETTINGS);
    unchecked.boot().expect("apply unsigned settings");
    fs::remove_file(unchecked.path("ck-config/config.json")).expect("delete settings");
    fs::remove_file(unchecked.path("var/lib/ck/config/applied.json"))
        .expect("remove persistent copy");
    let booted = load_for_boot(&unchecked.root).expect("fallback to legacy etc copy");
    assert_eq!(booted.trust, Trust::Missing);
    assert!(!booted.loaded.verified);
    assert_eq!(booted.loaded.config.stick_id.as_str(), "03c9f556");
}

#[test]
fn persisted_envelope_round_trips_at_max_settings_and_signature_limits_with_escaping() {
    let key = ConfigSigningKey::generate();
    let stick = Stick::new(&[&key]);
    // Pad settings with `\n` up to the 1 MiB limit, and pad the signature with `\n` up to 4096 bytes.
    let pad = "\n".repeat(1024 * 1024 - SETTINGS.len());
    let max_settings = format!("{SETTINGS}{pad}");
    assert_eq!(max_settings.len(), 1024 * 1024);
    let sig_base = key.sign(max_settings.as_bytes()).to_file_text();
    let sig_pad = "\n".repeat(4096 - sig_base.len());
    let max_sig = format!("{sig_base}{sig_pad}");
    assert_eq!(max_sig.len(), 4096);

    fs::write(stick.path("ck-config/config.json"), &max_settings).expect("settings");
    fs::write(stick.path("ck-config/config.json.sig"), &max_sig).expect("sig");
    stick.boot().expect("boot at input limits");

    fs::remove_file(stick.path("ck-config/config.json")).expect("delete settings");
    fs::remove_file(stick.path("ck-config/config.json.sig")).expect("delete sig");
    let booted = load_for_boot(&stick.root).expect("read max-size persisted envelope");
    assert_eq!(booted.trust, Trust::Missing);
    assert!(booted.loaded.verified);
    assert_eq!(booted.loaded.raw.len(), 1024 * 1024);
}

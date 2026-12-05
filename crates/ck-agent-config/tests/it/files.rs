//! Files the admin listed in the settings: placed from the config partition only when they match
//! the list, never over anything that is already there, and taken back when no longer listed.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use ck_agent_config::{Error, Root, apply_files, load};
use tempfile::TempDir;

fn sha256(bytes: &[u8]) -> String {
    ck_crypto::sha256_hex(bytes)
}

/// One entry of the list, for bytes that sit on the partition as `file-<number>`.
fn entry(name: &str, target: &str, number: usize, bytes: &[u8]) -> String {
    format!(
        r#"{{"name": {name:?}, "target": "{target}", "stored": "file-{number}", "size": {}, "sha256": "{}"}}"#,
        bytes.len(),
        sha256(bytes)
    )
}

fn settings(entries: &[String]) -> String {
    format!(
        r#"{{
    "schema": 1,
    "stick_id": "03c9f556",
    "created_at": "2026-11-10T15:22",
    "token": "the-secret",
    "team": "Team A",
    "site": "Lab 1",
    "files": [{}]
}}"#,
        entries.join(",")
    )
}

fn put(dir: &TempDir, path: &str, content: &[u8]) {
    let file = dir.path().join(path);
    fs::create_dir_all(file.parent().expect("parent")).expect("folder");
    fs::write(file, content).expect(path);
}

/// A stick with a contestant home, a template with the image's Desktop and the given partition files.
fn stick(entries: &[String], stored: &[(&str, &[u8])]) -> (TempDir, Root) {
    let dir = TempDir::new().expect("temp dir");
    put(&dir, "ck-config/config.json", settings(entries).as_bytes());
    for (name, bytes) in stored {
        put(&dir, &format!("ck-config/{name}"), bytes);
    }
    put(
        &dir,
        "etc/passwd",
        b"root:x:0:0::/root:/bin/sh\ncontestant:x:1001:1001::/home/contestant:/bin/bash\n",
    );
    put(&dir, "etc/skel/Desktop/firefox.desktop", b"image launcher");
    fs::create_dir_all(dir.path().join("home/contestant/Desktop")).expect("home");
    let root = Root::new(dir.path());
    (dir, root)
}

fn run(root: &Root) -> Result<(), Error> {
    let loaded = load(root).expect("valid settings");
    apply_files(root, &loaded)
}

fn mode(dir: &TempDir, path: &str) -> u32 {
    fs::metadata(dir.path().join(path))
        .expect(path)
        .permissions()
        .mode()
        & 0o777
}

fn read(dir: &TempDir, path: &str) -> Vec<u8> {
    fs::read(dir.path().join(path)).expect(path)
}

fn exists(dir: &TempDir, path: &str) -> bool {
    fs::symlink_metadata(dir.path().join(path)).is_ok()
}

#[test]
fn places_each_file_on_its_folder_for_the_contestant_and_the_next_account() {
    let (handout, data) = (b"%PDF handout".as_slice(), b"1 2 3\n".as_slice());
    let (dir, root) = stick(
        &[
            entry("handout.pdf", "desktop", 1, handout),
            entry("input.txt", "documents", 2, data),
        ],
        &[("file-1", handout), ("file-2", data)],
    );
    run(&root).expect("apply");

    for base in ["home/contestant", "etc/skel"] {
        assert_eq!(read(&dir, &format!("{base}/Desktop/handout.pdf")), handout);
        assert_eq!(read(&dir, &format!("{base}/Documents/input.txt")), data);
        // Readable by the contestant, writable by nobody, never runnable.
        assert_eq!(mode(&dir, &format!("{base}/Desktop/handout.pdf")), 0o644);
    }
    assert!(!exists(&dir, "home/contestant/Desktop/input.txt"));
    assert_eq!(
        read(&dir, "etc/skel/Desktop/firefox.desktop"),
        b"image launcher"
    );
}

#[test]
fn a_file_that_does_not_match_its_entry_is_skipped_and_the_others_are_placed() {
    let good = b"good".as_slice();
    let (dir, root) = stick(
        &[
            entry("changed.txt", "desktop", 1, b"what was listed"),
            entry("short.txt", "desktop", 2, b"what was listed"),
            entry("missing.txt", "desktop", 3, b"gone"),
            entry("good.txt", "desktop", 4, good),
        ],
        &[
            ("file-1", b"what was LISTED"),
            ("file-2", b"what"),
            ("file-4", good),
        ],
    );
    run(&root).expect("apply");

    for name in ["changed.txt", "short.txt", "missing.txt"] {
        assert!(
            !exists(&dir, &format!("home/contestant/Desktop/{name}")),
            "{name}"
        );
        assert!(!exists(&dir, &format!("etc/skel/Desktop/{name}")), "{name}");
    }
    assert_eq!(read(&dir, "home/contestant/Desktop/good.txt"), good);
}

#[test]
fn a_name_that_is_taken_is_never_replaced() {
    let bytes = b"admin's".as_slice();
    let (dir, root) = stick(
        &[
            entry("notes.txt", "desktop", 1, bytes),
            entry("firefox", "desktop", 2, bytes),
        ],
        &[("file-1", bytes), ("file-2", bytes)],
    );
    put(
        &dir,
        "home/contestant/Desktop/notes.txt",
        b"contestant's own",
    );
    put(&dir, "etc/skel/Desktop/firefox", b"image file");
    run(&root).expect("apply");

    assert_eq!(
        read(&dir, "home/contestant/Desktop/notes.txt"),
        b"contestant's own"
    );
    assert_eq!(read(&dir, "etc/skel/Desktop/firefox"), b"image file");
    assert_eq!(read(&dir, "etc/skel/Desktop/notes.txt"), bytes);
}

#[test]
fn a_link_in_the_way_is_not_followed() {
    let bytes = b"admin's".as_slice();
    let (dir, root) = stick(
        &[
            entry("a.txt", "desktop", 1, bytes),
            entry("b.txt", "documents", 2, bytes),
        ],
        &[("file-1", bytes), ("file-2", bytes)],
    );
    let outside = TempDir::new().expect("outside");
    // The contestant made Documents a link to a folder elsewhere, and a.txt a link to a file.
    symlink(outside.path(), dir.path().join("home/contestant/Documents")).expect("link folder");
    let target = outside.path().join("target");
    fs::write(&target, "kept").expect("target");
    symlink(&target, dir.path().join("home/contestant/Desktop/a.txt")).expect("link file");
    run(&root).expect("apply");

    assert_eq!(fs::read_dir(outside.path()).expect("outside").count(), 1);
    assert_eq!(fs::read(&target).expect("target"), b"kept");
    assert_eq!(read(&dir, "etc/skel/Documents/b.txt"), bytes);
}

#[test]
fn a_stick_without_the_account_fills_only_the_template() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    fs::remove_file(dir.path().join("etc/passwd")).expect("passwd");
    run(&root).expect("apply");
    assert!(exists(&dir, "etc/skel/Desktop/a.txt"));
    assert!(!exists(&dir, "home/contestant/Desktop/a.txt"));
}

#[test]
fn running_again_gives_the_same_result() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    run(&root).expect("first");
    run(&root).expect("second");
    assert_eq!(read(&dir, "home/contestant/Desktop/a.txt"), bytes);
    assert_eq!(read(&dir, "etc/skel/Desktop/a.txt"), bytes);
}

#[test]
fn what_is_no_longer_listed_is_taken_back_but_a_changed_file_stays() {
    let (old, kept, other) = (b"old".as_slice(), b"kept".as_slice(), b"other".as_slice());
    let (dir, root) = stick(
        &[
            entry("old.txt", "desktop", 1, old),
            entry("kept.txt", "documents", 2, kept),
            entry("other.txt", "desktop", 3, other),
        ],
        &[("file-1", old), ("file-2", kept), ("file-3", other)],
    );
    run(&root).expect("first boot");

    // The admin writes the stick again: one file gone, one the contestant has changed.
    put(
        &dir,
        "ck-config/config.json",
        settings(&[entry("kept.txt", "documents", 2, kept)]).as_bytes(),
    );
    fs::write(
        dir.path().join("home/contestant/Desktop/other.txt"),
        "my own work",
    )
    .expect("edit");
    run(&root).expect("second boot");

    assert!(!exists(&dir, "home/contestant/Desktop/old.txt"));
    assert!(!exists(&dir, "etc/skel/Desktop/old.txt"));
    assert_eq!(read(&dir, "home/contestant/Documents/kept.txt"), kept);
    assert_eq!(
        read(&dir, "home/contestant/Desktop/other.txt"),
        b"my own work"
    );
    assert!(!exists(&dir, "etc/skel/Desktop/other.txt"));
}

#[test]
fn with_no_files_nothing_is_written() {
    let (dir, root) = stick(&[], &[]);
    run(&root).expect("apply");
    assert!(!exists(&dir, "var/lib/ck/placed-files.json"));
    assert!(!exists(&dir, "home/contestant/Documents"));
}

#[test]
fn the_record_of_placed_files_is_for_root_only_and_holds_no_content() {
    let bytes = b"secret handout text".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    run(&root).expect("apply");
    assert_eq!(mode(&dir, "var/lib/ck/placed-files.json"), 0o600);
    let record = String::from_utf8(read(&dir, "var/lib/ck/placed-files.json")).expect("text");
    assert!(!record.contains("secret handout"));
}

#[test]
fn a_damaged_record_is_ignored_and_rewritten() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    put(&dir, "var/lib/ck/placed-files.json", b"{not json");
    run(&root).expect("apply");
    let record: serde_json::Value =
        serde_json::from_slice(&read(&dir, "var/lib/ck/placed-files.json")).expect("json");
    assert_eq!(record.as_array().expect("list").len(), 2);
}

#[test]
fn a_record_cannot_make_the_agent_remove_files_it_did_not_place() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    put(&dir, "etc/important", b"system file");
    let wrong = sha256(b"something else");
    let record = format!(r#"[{{"path": "/etc/important", "sha256": "{wrong}"}}]"#);
    put(&dir, "var/lib/ck/placed-files.json", record.as_bytes());
    run(&root).expect("apply");
    assert_eq!(read(&dir, "etc/important"), b"system file");
}

#[test]
fn hostile_names_and_stored_names_stop_the_settings_before_anything_is_placed() {
    let bytes = b"x".as_slice();
    for (name, stored) in [
        ("../../etc/passwd", "file-1"),
        ("a/b.txt", "file-1"),
        (".bashrc", "file-1"),
        ("run.desktop", "file-1"),
        ("a.txt", "../config.json"),
        ("a.txt", "config.json"),
        ("a.txt", "file-1/../../x"),
    ] {
        let list = format!(
            r#"{{"name": {name:?}, "target": "desktop", "stored": {stored:?}, "size": 1, "sha256": "{}"}}"#,
            sha256(bytes)
        );
        let (dir, root) = stick(&[list], &[("file-1", bytes)]);
        assert!(
            matches!(load(&root), Err(Error::SettingsInvalid(_))),
            "{name:?} {stored:?}"
        );
        assert!(!exists(&dir, "etc/skel/Desktop/passwd"));
    }
}

#[test]
fn a_file_still_listed_stays_when_its_source_is_gone() {
    let bytes = b"keep me".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    run(&root).expect("first boot");
    fs::remove_file(dir.path().join("ck-config/file-1")).expect("source gone");
    run(&root).expect("second boot");
    assert_eq!(read(&dir, "home/contestant/Desktop/a.txt"), bytes);
    assert_eq!(read(&dir, "etc/skel/Desktop/a.txt"), bytes);
    // And it is still taken back when the settings stop listing it.
    put(&dir, "ck-config/config.json", settings(&[]).as_bytes());
    run(&root).expect("third boot");
    assert!(!exists(&dir, "home/contestant/Desktop/a.txt"));
}

#[test]
fn a_half_written_leftover_of_a_power_cut_does_not_keep_the_file_away() {
    let bytes = b"complete file".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    // What an interrupted run leaves under the temporary name.
    put(&dir, "home/contestant/Desktop/.a.txt.ck-tmp", b"compl");
    run(&root).expect("apply");
    assert_eq!(read(&dir, "home/contestant/Desktop/a.txt"), bytes);
    assert!(!exists(&dir, "home/contestant/Desktop/.a.txt.ck-tmp"));
    assert!(!exists(&dir, "etc/skel/Desktop/.a.txt.ck-tmp"));
}

#[test]
fn taking_back_never_goes_through_a_folder_that_became_a_link() {
    let bytes = b"same bytes".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    run(&root).expect("first boot");

    // The contestant swaps Desktop for a link to a folder that holds a file of the same name and
    // bytes, which the agent could remove as root.
    let elsewhere = TempDir::new().expect("elsewhere");
    fs::write(elsewhere.path().join("a.txt"), bytes).expect("decoy");
    fs::rename(
        dir.path().join("home/contestant/Desktop"),
        dir.path().join("home/contestant/Desktop.old"),
    )
    .expect("move");
    symlink(elsewhere.path(), dir.path().join("home/contestant/Desktop")).expect("link");
    put(&dir, "ck-config/config.json", settings(&[]).as_bytes());
    run(&root).expect("second boot");

    assert_eq!(
        fs::read(elsewhere.path().join("a.txt")).expect("decoy"),
        bytes
    );

    // The real folder comes back: the file placed there is still taken back.
    fs::remove_file(dir.path().join("home/contestant/Desktop")).expect("unlink");
    fs::rename(
        dir.path().join("home/contestant/Desktop.old"),
        dir.path().join("home/contestant/Desktop"),
    )
    .expect("move back");
    run(&root).expect("third boot");
    assert!(!exists(&dir, "home/contestant/Desktop/a.txt"));
    assert!(exists(&elsewhere, "a.txt"));
}

#[test]
fn a_file_that_was_already_there_is_not_taken_back_even_with_the_same_bytes() {
    let bytes = b"same".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    put(&dir, "etc/skel/Desktop/a.txt", bytes);
    run(&root).expect("first boot");
    put(&dir, "ck-config/config.json", settings(&[]).as_bytes());
    run(&root).expect("second boot");
    assert_eq!(read(&dir, "etc/skel/Desktop/a.txt"), bytes);
}

#[test]
fn an_entry_at_the_temporary_name_that_is_not_the_agents_stays() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    // A link, since a test cannot make a file of another owner.
    let temporary = dir.path().join("home/contestant/Desktop/.a.txt.ck-tmp");
    symlink("nowhere", &temporary).expect("link");
    run(&root).expect("apply");
    assert!(exists(&dir, "home/contestant/Desktop/.a.txt.ck-tmp"));
    assert_eq!(read(&dir, "etc/skel/Desktop/a.txt"), bytes);
}

#[test]
fn a_leftover_is_removed_when_its_file_never_arrived_and_is_no_longer_listed() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    run(&root).expect("first boot");
    // As a power cut before the final name leaves it.
    fs::rename(
        dir.path().join("home/contestant/Desktop/a.txt"),
        dir.path().join("home/contestant/Desktop/.a.txt.ck-tmp"),
    )
    .expect("rename");
    put(&dir, "ck-config/config.json", settings(&[]).as_bytes());
    run(&root).expect("second boot");
    assert!(!exists(&dir, "home/contestant/Desktop/.a.txt.ck-tmp"));
}

#[test]
fn a_folder_that_is_a_link_leaves_no_record_to_take_back_through() {
    let bytes = b"same".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    // The real folder, with a file the agent did not place, is moved aside for a link.
    let desktop = dir.path().join("home/contestant/Desktop");
    let aside = dir.path().join("home/contestant/Desktop.old");
    put(&dir, "home/contestant/Desktop/a.txt", bytes);
    fs::rename(&desktop, &aside).expect("move");
    let elsewhere = TempDir::new().expect("elsewhere");
    symlink(elsewhere.path(), &desktop).expect("link");
    run(&root).expect("first boot");

    fs::remove_file(&desktop).expect("unlink");
    fs::rename(&aside, &desktop).expect("move back");
    put(&dir, "ck-config/config.json", settings(&[]).as_bytes());
    run(&root).expect("second boot");
    assert_eq!(read(&dir, "home/contestant/Desktop/a.txt"), bytes);
}

#[test]
fn a_file_that_cannot_be_read_is_taken_back_on_a_later_boot() {
    let bytes = b"x".as_slice();
    let (dir, root) = stick(&[entry("a.txt", "desktop", 1, bytes)], &[("file-1", bytes)]);
    run(&root).expect("first boot");
    let placed = dir.path().join("home/contestant/Desktop/a.txt");
    let set = |mode| fs::set_permissions(&placed, fs::Permissions::from_mode(mode)).expect("mode");
    set(0o000);
    if fs::File::open(&placed).is_ok() {
        eprintln!("skipped: this user reads files without permission");
        return;
    }
    put(&dir, "ck-config/config.json", settings(&[]).as_bytes());
    run(&root).expect("second boot");
    assert!(exists(&dir, "home/contestant/Desktop/a.txt"));
    set(0o644);
    run(&root).expect("third boot");
    assert!(!exists(&dir, "home/contestant/Desktop/a.txt"));
}

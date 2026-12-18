//! The evidence log: what happened on the stick, kept encrypted for the organisers.
//!
//! `var/lib/ck/evidence/<boot_id>.log` has one line per item: the base64 of an `age` blob made for
//! `data_recipient`. Each blob holds JSON with `prev_sha256`, the SHA-256 (hex) of the previous line's
//! text without its newline, so the agent chains without reading plaintext back and the Hub checks the
//! chain after decrypting. A crash loses at most the line being written. Without a recipient nothing is
//! written: there is no plaintext evidence.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use base64::Engine;
use ck_protocol::{EvidenceKind, EvidenceRef, FIRST_PREV_HASH, Timestamp};
use serde::Serialize;
use serde_json::Value;

pub(crate) const FOLDER: &str = "var/lib/ck/evidence";
/// A line is an event payload (at most 16 KiB) encrypted and in base64, so it fits well inside this.
const TAIL: u64 = 128 * 1024;

#[derive(Serialize)]
struct Line<'a> {
    prev_sha256: &'a str,
    at: Timestamp,
    kind: &'a str,
    item: &'a Value,
}

fn folder(root: &Path) -> PathBuf {
    root.join(FOLDER)
}

/// The boot id names files, so it must be a plain token (the kernel's is a UUID).
fn valid_boot(boot_id: &str) -> bool {
    !boot_id.is_empty()
        && boot_id.len() <= 64
        && boot_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn private_folder(root: &Path) -> io::Result<PathBuf> {
    let folder = folder(root);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    Ok(folder)
}

/// Appends one item, encrypted and chained, and returns the reference of the line as written.
/// `label` says what it is (`alert`, `command`, `self_test`, `fallback`, `pause`, `note`, `screenshot`).
pub(crate) fn append(
    root: &Path,
    recipient: &str,
    boot_id: &str,
    at: Timestamp,
    label: &str,
    item: &Value,
) -> io::Result<EvidenceRef> {
    if !valid_boot(boot_id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad boot id"));
    }
    let folder = private_folder(root)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(folder.join(format!("{boot_id}.log")))?;
    // Several processes (alerts, capture, the main loop) append to the same boot's log.
    file.lock()?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    // A crash can leave a half line at the end: cut back to the last whole one.
    let whole = match tail.iter().rposition(|byte| *byte == b'\n') {
        Some(newline) => newline + 1,
        None if start == 0 => 0,
        None => return Err(io::Error::other("the evidence log has an oversized line")),
    };
    let prev = match tail[..whole].strip_suffix(b"\n") {
        None => FIRST_PREV_HASH.to_owned(),
        Some(lines) => match lines.iter().rposition(|byte| *byte == b'\n') {
            Some(newline) => ck_crypto::sha256_hex(&lines[newline + 1..]),
            // The last line starts before the window: it cannot be hashed whole.
            None if start > 0 => {
                return Err(io::Error::other("the evidence log has an oversized line"));
            }
            None => ck_crypto::sha256_hex(lines),
        },
    };
    let plain = serde_json::to_vec(&Line {
        prev_sha256: &prev,
        at,
        kind: label,
        item,
    })?;
    let mut blob = Vec::new();
    crate::encrypt_recording(recipient, &plain[..], &mut blob)?;
    let mut text = base64::engine::general_purpose::STANDARD.encode(blob);
    let sha256 = ck_crypto::sha256_hex(text.as_bytes());
    let size = text.len() as u64;
    text.push('\n');
    file.set_len(start + whole as u64)?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    if len == 0 {
        File::open(&folder)?.sync_all()?;
    }
    Ok(EvidenceRef {
        sha256,
        size,
        kind: if label == "self_test" {
            EvidenceKind::SelfTest
        } else {
            EvidenceKind::Log
        },
    })
}

fn picture_path(root: &Path, boot_id: &str, name: &str) -> PathBuf {
    folder(root).join(format!("{boot_id}-{name}.age"))
}

/// Keeps the encrypted picture beside the log and logs its hash and name. A picture sent again after a
/// failed upload keeps its first copy: returns the bytes to send, which are those of the kept file.
pub(crate) fn keep_picture(
    root: &Path,
    recipient: &str,
    boot_id: &str,
    at: Timestamp,
    name: &str,
    ciphertext: Vec<u8>,
) -> io::Result<Vec<u8>> {
    if !valid_boot(boot_id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad boot id"));
    }
    let folder = private_folder(root)?;
    let path = picture_path(root, boot_id, name);
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return fs::read(path),
        Err(error) => return Err(error),
    };
    file.write_all(&ciphertext)?;
    file.sync_all()?;
    File::open(folder)?.sync_all()?;
    let item = serde_json::json!({"file": name, "sha256": ck_crypto::sha256_hex(&ciphertext)});
    append(root, recipient, boot_id, at, "screenshot", &item)?;
    Ok(ciphertext)
}

/// The reference of a picture kept by [`keep_picture`], if it is there.
pub(crate) fn picture_ref(root: &Path, boot_id: &str, name: &str) -> Option<EvidenceRef> {
    let bytes = fs::read(picture_path(root, boot_id, name)).ok()?;
    Some(EvidenceRef {
        sha256: ck_crypto::sha256_hex(&bytes),
        size: bytes.len() as u64,
        kind: EvidenceKind::Screenshot,
    })
}

/// Copies all complete lines (ending at the last newline) of `source` into `dest` while holding a
/// shared advisory lock on `source`. Returns the number of bytes written (`0` when `source` is empty
/// or has only an unfinished first line). Never modifies or removes `source`.
pub(crate) fn snapshot_to(source: &Path, dest: &Path) -> io::Result<u64> {
    let mut input = File::open(source)?;
    // Shared lock matches `append`'s exclusive lock so we never race a half-written line or truncation.
    input.lock_shared()?;
    let len = input.metadata()?.len();
    if len == 0 {
        return Ok(0);
    }
    let start = len.saturating_sub(TAIL);
    input.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    input.read_to_end(&mut tail)?;
    let whole = match tail.iter().rposition(|byte| *byte == b'\n') {
        Some(newline) => start + (newline as u64) + 1,
        None if start == 0 => return Ok(0),
        None => return Err(io::Error::other("the evidence log has an oversized line")),
    };
    input.seek(SeekFrom::Start(0))?;
    let mut output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(dest)?;
    let copied = io::copy(&mut input.take(whole), &mut output)?;
    output.flush()?;
    Ok(copied)
}

/// The log of `boot_id` and the other closed ones are the `.log` files here.
pub(crate) fn logs(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(folder(root)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "log") {
            found.push(path);
        }
    }
    found.sort_unstable();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    const MARKER: &str = "plaintext-marker-4821";

    #[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
    fn setup() -> (tempfile::TempDir, age::x25519::Identity, String) {
        let identity = age::x25519::Identity::generate();
        let recipient = identity.to_public().to_string();
        (tempfile::tempdir().expect("temp"), identity, recipient)
    }

    fn at() -> Timestamp {
        "2026-12-10T10:00:00Z".parse().expect("time")
    }

    fn lines(root: &Path, boot: &str) -> Vec<String> {
        fs::read_to_string(folder(root).join(format!("{boot}.log")))
            .expect("log")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn open(identity: &age::x25519::Identity, line: &str) -> Value {
        let blob = base64::engine::general_purpose::STANDARD
            .decode(line)
            .expect("base64");
        serde_json::from_slice(&age::decrypt(identity, &blob).expect("decrypt")).expect("json")
    }

    #[test]
    fn lines_form_a_hash_chain() {
        let (dir, identity, recipient) = setup();
        for n in 0..3 {
            append(
                dir.path(),
                &recipient,
                "boot-1",
                at(),
                "alert",
                &serde_json::json!({"n": n}),
            )
            .expect("append");
        }
        let lines = lines(dir.path(), "boot-1");
        assert_eq!(lines.len(), 3);
        let mut prev = FIRST_PREV_HASH.to_owned();
        for line in &lines {
            assert_eq!(open(&identity, line)["prev_sha256"], prev.as_str());
            prev = ck_crypto::sha256_hex(line.as_bytes());
        }
    }

    #[test]
    fn a_half_written_line_is_dropped_and_the_chain_goes_on() {
        let (dir, identity, recipient) = setup();
        let item = serde_json::json!({});
        append(dir.path(), &recipient, "boot-1", at(), "alert", &item).expect("first");
        let path = folder(dir.path()).join("boot-1.log");
        let mut file = OpenOptions::new().append(true).open(&path).expect("open");
        file.write_all(b"AgeHalfWrit").expect("torn");
        let kept = append(dir.path(), &recipient, "boot-1", at(), "alert", &item).expect("second");
        let lines = lines(dir.path(), "boot-1");
        assert_eq!(lines.len(), 2);
        assert_eq!(
            open(&identity, &lines[1])["prev_sha256"],
            ck_crypto::sha256_hex(lines[0].as_bytes()).as_str()
        );
        assert_eq!(kept.sha256, ck_crypto::sha256_hex(lines[1].as_bytes()));
    }

    #[test]
    fn nothing_readable_is_on_disk_and_the_recipient_reads_it() {
        let (dir, identity, recipient) = setup();
        let item = serde_json::json!({"text": MARKER});
        append(dir.path(), &recipient, "boot-1", at(), "note", &item).expect("append");
        keep_picture(
            dir.path(),
            &recipient,
            "boot-1",
            at(),
            "screenshot-a.jpg",
            b"cipher".to_vec(),
        )
        .expect("picture");
        // A second try keeps the first copy and logs nothing more.
        let again = keep_picture(
            dir.path(),
            &recipient,
            "boot-1",
            at(),
            "screenshot-a.jpg",
            b"other".to_vec(),
        )
        .expect("again");
        assert_eq!(again, b"cipher");
        assert_eq!(lines(dir.path(), "boot-1").len(), 2);
        for entry in fs::read_dir(folder(dir.path())).expect("dir") {
            let bytes = fs::read(entry.expect("entry").path()).expect("read");
            assert!(!String::from_utf8_lossy(&bytes).contains(MARKER));
        }
        assert_eq!(
            open(&identity, &lines(dir.path(), "boot-1")[0])["item"]["text"],
            MARKER
        );
        assert_eq!(
            picture_ref(dir.path(), "boot-1", "screenshot-a.jpg")
                .expect("ref")
                .size,
            6
        );
    }

    #[test]
    fn a_bad_boot_id_writes_nothing() {
        let (dir, _, recipient) = setup();
        let item = serde_json::json!({});
        assert!(append(dir.path(), &recipient, "../x", at(), "alert", &item).is_err());
        assert!(!folder(dir.path()).exists());
    }

    #[test]
    fn snapshot_copies_only_complete_lines_without_touching_active_log() {
        let (dir, _, recipient) = setup();
        let item = serde_json::json!({"ok": true});
        append(dir.path(), &recipient, "boot-1", at(), "alert", &item).expect("append");
        let path = folder(dir.path()).join("boot-1.log");
        let clean = fs::read(&path).expect("clean");
        // Append a simulated torn trailing line that has not been newline-terminated yet.
        let mut file = OpenOptions::new().append(true).open(&path).expect("open");
        file.write_all(b"partial-line-without-newline")
            .expect("torn");
        let before = fs::read(&path).expect("before");

        let snap = folder(dir.path()).join(".boot-1.log.snap");
        let written = snapshot_to(&path, &snap).expect("snapshot");
        assert_eq!(written, clean.len() as u64);
        assert_eq!(fs::read(&snap).expect("snap"), clean);
        // Active log is completely untouched (not truncated or deleted).
        assert_eq!(fs::read(&path).expect("after"), before);
    }

    #[test]
    fn snapshot_returns_zero_for_unfinished_first_line() {
        let (dir, _, _) = setup();
        let dir_path = private_folder(dir.path()).expect("folder");
        let path = dir_path.join("boot-2.log");
        fs::write(&path, b"not-finished-yet").expect("write");
        let snap = dir_path.join(".boot-2.log.snap");
        assert_eq!(snapshot_to(&path, &snap).expect("snapshot"), 0);
        assert!(!snap.exists());
    }
}

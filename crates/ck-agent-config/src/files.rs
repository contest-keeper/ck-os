//! Puts the files the admin listed in the settings on the contestant's Desktop and in Documents.
//!
//! The bytes are on the `CKCONFIG` partition under generated names, and the settings (signed by the
//! Hub) say each file's name, folder, size and SHA-256. A file is copied only when what is on the
//! partition matches that list. Like the rest of the agent's work this starts from what the admin
//! chose and runs again at every boot: files placed by an earlier boot that the settings no longer
//! list are taken away.
//!
//! Files go to the contestant's home and to `/etc/skel`, which the team reset builds the next
//! account from, so they are there after a reset too. They belong to root and nobody can write
//! them (0644); the contestant can still delete one from a folder of their own.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write as _};
use std::path::Path;

use ck_protocol::{CONFIG_MOUNT_POINT, MAX_STICK_FILES_TOTAL_BYTES, StickFile};
use serde::{Deserialize, Serialize};

use crate::apply::write;
use crate::error::Error;
use crate::load::Loaded;
use crate::root::Root;

const HOME: &str = "/home/contestant";
const SKEL: &str = "/etc/skel";
const PASSWD: &str = "/etc/passwd";
const ACCOUNT: &str = "contestant";
/// What this code placed, so the next boot can take back what the settings no longer list. It is on
/// `/var`, which lasts across boots, like the contestant's home.
const PLACED: &str = "/var/lib/ck/placed-files.json";
/// The list is a few lines; a file this large is not ours.
const MAX_PLACED_BYTES: u64 = 256 * 1024;

#[derive(Debug, Serialize, Deserialize)]
struct Placed {
    /// Absolute path on the stick.
    path: String,
    sha256: String,
}

/// Places the listed files and takes back those of an earlier boot that are no longer listed.
///
/// A file that does not match its entry, or whose name is taken, is skipped with a warning; the
/// others are still placed.
///
/// # Errors
/// [`Error`] when the record of placed files cannot be read or written, or a folder cannot be made.
pub fn apply_files(root: &Root, loaded: &Loaded) -> Result<(), Error> {
    let before = read_placed(root);
    let mut kept = take_back(root, before);

    let wanted = &loaded.config.settings.files;
    let account = account(root);
    let mut placed = Vec::new();
    let mut contents = Vec::new();
    for file in wanted {
        if let Some(bytes) = read_verified(root, file) {
            contents.push((file, bytes));
        }
    }
    // The record goes down first: a power cut after a file is placed but before it is noted would
    // leave a file nobody takes back. Noting a file that was not placed yet costs nothing, because
    // taking back checks the file's hash.
    for (file, bytes) in &contents {
        let hash = ck_crypto::sha256_hex(bytes);
        for place in places(root, file, account.is_some()) {
            placed.push((place, hash.clone(), bytes));
        }
    }
    kept.extend(placed.iter().map(|(path, sha256, _)| Placed {
        path: path.clone(),
        sha256: sha256.clone(),
    }));
    write_placed(root, &kept)?;

    for (path, _, bytes) in &placed {
        place(root, path, bytes, account.as_ref())?;
    }
    Ok(())
}

/// The contestant's numeric ids, when the account exists.
// The ids are only used to give a folder away, which only happens on the stick (Linux).
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Copy)]
struct Account {
    uid: u32,
    gid: u32,
}

fn account(root: &Root) -> Option<Account> {
    let passwd = fs::read_to_string(root.path(PASSWD)).ok()?;
    for line in passwd.lines() {
        let mut fields = line.split(':');
        if fields.next() != Some(ACCOUNT) {
            continue;
        }
        let uid = fields.nth(1)?.parse().ok()?;
        let gid = fields.next()?.parse().ok()?;
        return Some(Account { uid, gid });
    }
    None
}

/// Where a file goes: the template for the next account and, when the contestant's home exists,
/// that home.
fn places(root: &Root, file: &StickFile, has_account: bool) -> Vec<String> {
    let folder = file.target.folder();
    let mut places = vec![format!("{SKEL}/{folder}/{}", file.name)];
    let home_exists = fs::symlink_metadata(root.path(HOME)).is_ok_and(|meta| meta.is_dir());
    if has_account && home_exists {
        places.push(format!("{HOME}/{folder}/{}", file.name));
    }
    places
}

/// The bytes of the file on the partition, when they are what the settings say.
fn read_verified(root: &Root, file: &StickFile) -> Option<Vec<u8>> {
    let name = &file.name;
    // `stored` was checked to be one of the generated names, so it cannot leave the partition.
    let source = root.path(&format!("{CONFIG_MOUNT_POINT}/{}", file.stored));
    let opened = File::open(&source).and_then(|f| f.metadata().map(|meta| (f, meta)));
    let (handle, meta) = match opened {
        Ok(pair) => pair,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            tracing::warn!("the file {name} is not on the stick; skipped");
            return None;
        }
        Err(e) => {
            tracing::warn!("the file {name} cannot be read ({e}); skipped");
            return None;
        }
    };
    if !meta.is_file() || meta.len() != file.size {
        tracing::warn!("the file {name} is not the size the settings give; skipped");
        return None;
    }
    // One byte more than the size, so a file that grew since the check is noticed.
    let mut bytes = Vec::new();
    let read = handle.take(file.size + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 != file.size {
        tracing::warn!("the file {name} could not be read in full; skipped");
        return None;
    }
    if ck_crypto::sha256_hex(&bytes) != file.sha256 {
        tracing::warn!("the file {name} does not match its checksum; skipped");
        return None;
    }
    Some(bytes)
}

/// Writes one file for good, never over something that is already there.
fn place(
    root: &Root,
    absolute: &str,
    bytes: &[u8],
    account: Option<&Account>,
) -> Result<(), Error> {
    let target = root.path(absolute);
    let Some(folder) = target.parent() else {
        return Ok(());
    };
    if !prepare_folder(root, folder, absolute, account)? {
        return Ok(());
    }
    // `create_new` fails on any existing name, a link included, so nothing of the contestant's is
    // replaced and no link is followed.
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    set_mode(&mut options, 0o644);
    let mut file = match options.open(&target) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            tracing::warn!("{absolute} already exists; not replaced");
            return Ok(());
        }
        Err(e) => return Err(Error::io(format!("placing {absolute}"), e)),
    };
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if let Err(e) = result {
        drop(file);
        let _ = fs::remove_file(&target);
        return Err(Error::io(format!("placing {absolute}"), e));
    }
    Ok(())
}

/// Makes sure `folder` is a real folder: one the contestant made into a link is never followed, and
/// a missing one is made, owned by the contestant when the file goes to their home.
fn prepare_folder(
    root: &Root,
    folder: &Path,
    absolute: &str,
    account: Option<&Account>,
) -> Result<bool, Error> {
    match fs::symlink_metadata(folder) {
        Ok(meta) if meta.is_dir() => return Ok(true),
        Ok(_) => {
            tracing::warn!("the folder of {absolute} is not a folder; not placed");
            return Ok(false);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(format!("checking the folder of {absolute}"), e)),
    }
    fs::create_dir(folder).map_err(|e| Error::io(format!("making the folder of {absolute}"), e))?;
    let in_home = absolute.starts_with(&format!("{HOME}/"));
    if let (true, true, Some(account)) = (in_home, root.is_real_root(), account) {
        give_to(folder, *account)
            .map_err(|e| Error::io(format!("giving the folder of {absolute} to its owner"), e))?;
    }
    Ok(true)
}

/// Removes what an earlier boot placed, when it is still that file: a regular file of root with the
/// bytes that were placed. A file the contestant replaced, or a link, is left alone. Returns the
/// entries that could not be removed, to try again.
fn take_back(root: &Root, before: Vec<Placed>) -> Vec<Placed> {
    // Placed by this agent, so owned by whoever owns its record: root on the stick.
    let Ok(record) = fs::metadata(root.path(PLACED)) else {
        return Vec::new();
    };
    let mut stuck = Vec::new();
    for entry in before {
        let path = root.path(&entry.path);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || !same_owner(&meta, &record) || !has_hash(&path, &entry.sha256) {
            continue;
        }
        if let Err(e) = fs::remove_file(&path) {
            tracing::warn!("cannot take back {}: {e}", entry.path);
            stuck.push(entry);
        }
    }
    stuck
}

fn has_hash(path: &Path, sha256: &str) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    // A file past the largest one the settings allow is not one that was placed.
    let mut bytes = Vec::new();
    let read = file
        .take(MAX_STICK_FILES_TOTAL_BYTES + 1)
        .read_to_end(&mut bytes);
    read.is_ok() && ck_crypto::sha256_hex(&bytes) == sha256
}

/// An unreadable or damaged record counts as empty: the files stay where they are rather than the
/// agent guessing what to remove.
fn read_placed(root: &Root) -> Vec<Placed> {
    let path = root.path(PLACED);
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file.take(MAX_PLACED_BYTES).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn write_placed(root: &Root, entries: &[Placed]) -> Result<(), Error> {
    if entries.is_empty() && !root.path(PLACED).exists() {
        return Ok(());
    }
    let text = serde_json::to_vec(entries).expect("a list of paths always serializes");
    write(root, PLACED, &text, 0o600)
}

#[cfg(unix)]
fn set_mode(options: &mut OpenOptions, mode: u32) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(mode);
}

#[cfg(not(unix))]
fn set_mode(_options: &mut OpenOptions, _mode: u32) {}

#[cfg(unix)]
fn same_owner(first: &fs::Metadata, second: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    first.uid() == second.uid()
}

// Ownership only exists on the stick (Linux); tests on Windows only need the crate to build.
#[cfg(not(unix))]
fn same_owner(_first: &fs::Metadata, _second: &fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn give_to(folder: &Path, account: Account) -> std::io::Result<()> {
    std::os::unix::fs::chown(folder, Some(account.uid), Some(account.gid))
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn give_to(_folder: &Path, _account: Account) -> std::io::Result<()> {
    Ok(())
}

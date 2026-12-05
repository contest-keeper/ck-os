//! The organiser's allowed sites. The `set_allowed_sites` list is added on top of the settings'
//! list, or the image's own; the `replace_allowed_sites` list takes the place of all of that. Both
//! are saved on the stick and applied at every boot and when a command comes.
//!
//! No list here can cut the stick off from the Hub: the agent's heartbeats and uploads, the clock
//! and the network service do not use the proxy. They set `.proxy(None)` and run in `cknet.slice`,
//! which the network lock lets out directly (`netlock.nft`). So no entry is forced into a list.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;

use ck_protocol::{
    Firewall, MAX_ALLOWED_SITES, Settings, allowed_sites_sha256, from_proxy_domain,
    to_proxy_domain, validate_allowed_sites,
};

use crate::apply::{
    GENERATED, SQUID_ALLOWLIST, allowlist, image_absent_path, image_copy_path, image_list,
    keep_image_copy, restore_image_copy, write,
};
use crate::error::Error;
use crate::root::Root;

/// The list as the Hub sent it.
const SAVED: &str = "/var/lib/ck/sites/allowed.json";

/// The list that replaces everything else, as the Hub sent it.
const REPLACED: &str = "/var/lib/ck/sites/replaced.json";

/// The most text of the proxy's list a heartbeat carries; the Hub refuses a heartbeat over 64 KiB.
const MAX_REPORTED_BYTES: usize = 32 * 1024;

enum Replacement {
    None,
    List(Vec<String>),
    /// Saved but unreadable. Everything is blocked: the built-in list may hold sites that were
    /// taken away, so falling back to it would open them again.
    Damaged,
}

impl Replacement {
    /// The list the proxy gets instead of the usual one.
    fn list(&self) -> Option<&[String]> {
        match self {
            Self::None => None,
            Self::List(sites) => Some(sites),
            Self::Damaged => Some(&[]),
        }
    }
}

fn saved_replacement(root: &Root) -> Replacement {
    let bytes = match fs::read(root.path(REPLACED)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Replacement::None,
        Err(e) => {
            tracing::error!(
                "the saved list of sites cannot be read, so every site is blocked: {e}"
            );
            return Replacement::Damaged;
        }
    };
    // Checked again here, so nothing but a valid entry ever reaches the proxy.
    match serde_json::from_slice::<Vec<String>>(&bytes) {
        Ok(sites) if validate_allowed_sites(&sites).is_ok() => Replacement::List(sites),
        _ => {
            tracing::error!("the saved list of sites is not valid, so every site is blocked");
            Replacement::Damaged
        }
    }
}

/// The saved list. A damaged one counts as none: the stick then reports the empty list's hash and
/// the Hub sends its list again.
fn saved_sites(root: &Root) -> Vec<String> {
    let bytes = match fs::read(root.path(SAVED)) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                tracing::warn!("the saved allowed sites cannot be read: {e}");
            }
            return Vec::new();
        }
    };
    // Checked again here, so nothing but a valid entry ever reaches the proxy.
    match serde_json::from_slice::<Vec<String>>(&bytes) {
        Ok(sites) if validate_allowed_sites(&sites).is_ok() => sites,
        _ => {
            tracing::warn!("the saved allowed sites are not a valid list, so they are not used");
            Vec::new()
        }
    }
}

/// What the proxy's list has to hold, or `None` when there should be no file.
fn wanted(
    root: &Root,
    settings: &Settings,
    sites: &[String],
    replacement: Option<&[String]>,
) -> Result<Option<String>, Error> {
    if let Some(replacement) = replacement {
        return Ok(Some(merged("", replacement)));
    }
    let base = match allowlist(settings) {
        Some(list) => Some(list),
        None => image_list(root)?,
    };
    if sites.is_empty() {
        return Ok(base);
    }
    Ok(Some(merged(&base.unwrap_or_default(), sites)))
}

/// The base list and the organiser's sites as one sorted list, lowercased and without covered entries. Squid refuses to
/// start ("Bungled") on a name listed next to a wildcard that covers it, so none may stay.
pub(crate) fn merged(base: &str, sites: &[String]) -> String {
    let mut domains: BTreeSet<String> = base
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .flat_map(str::split_whitespace)
        .map(str::to_ascii_lowercase)
        .collect();
    domains.extend(sites.iter().map(|site| to_proxy_domain(site)));
    let mut list = GENERATED.to_owned();
    for domain in &domains {
        let covered = domains.iter().any(|wide| {
            wide != domain
                && wide.starts_with('.')
                && (domain.ends_with(wide.as_str()) || wide[1..] == **domain)
        });
        if !covered {
            let _ = writeln!(list, "{domain}");
        }
    }
    list
}

fn write_allowlist(
    root: &Root,
    settings: &Settings,
    sites: &[String],
    replacement: Option<&[String]>,
) -> Result<(), Error> {
    // No sites chosen anywhere: keep the image's own list rather than block everything. A list
    // written for an earlier boot is replaced by the image's own, not kept.
    if replacement.is_none() && sites.is_empty() && allowlist(settings).is_none() {
        tracing::warn!("no allowed sites in the settings; using the image's list");
        return restore_image_copy(root, SQUID_ALLOWLIST);
    }
    // Before the first change, so the image's list is never lost under the organiser's.
    keep_image_copy(root, SQUID_ALLOWLIST)?;
    match wanted(root, settings, sites, replacement)? {
        Some(list) => write(root, SQUID_ALLOWLIST, list.as_bytes(), 0o644),
        None => Ok(()),
    }
}

/// At boot: the saved replacing list, or the list from the settings with the saved sites on top.
/// No Hub is needed.
pub(crate) fn apply_saved(root: &Root, settings: &Settings) -> Result<(), Error> {
    let replacement = saved_replacement(root);
    write_allowlist(root, settings, &saved_sites(root), replacement.list())
}

/// At boot, before the settings are read: a saved replacing list needs none of them, and must hold
/// also when they are refused or a step before the proxy's list fails. Otherwise the proxy would
/// start with the image's longer list.
///
/// # Errors
/// [`Error::Io`] when the proxy's list cannot be written. It is then removed, if it can be.
pub fn apply_saved_replacement(root: &Root) -> Result<(), Error> {
    let Some(list) = saved_replacement(root)
        .list()
        .map(|sites| merged("", sites))
    else {
        return Ok(());
    };
    let written = keep_image_copy(root, SQUID_ALLOWLIST)
        .and_then(|()| write(root, SQUID_ALLOWLIST, list.as_bytes(), 0o644));
    if written.is_err() {
        block_every_site(root);
    }
    written
}

/// Takes the proxy's list away: Squid reads a missing list as an empty one. Neither step needs free
/// space, which is the likeliest reason to be here. A list that was never copied is the image's only
/// one, so it becomes the copy.
fn block_every_site(root: &Root) {
    let live = root.path(SQUID_ALLOWLIST);
    let copy = root.path(&image_copy_path(SQUID_ALLOWLIST));
    // With "the image has no list" on record, what is in force is ours and never becomes the copy.
    let none = root.path(&image_absent_path(SQUID_ALLOWLIST));
    let uncopied = [&copy, &none]
        .iter()
        .all(|path| matches!(path.try_exists(), Ok(false)));
    if uncopied && fs::rename(&live, &copy).is_ok() {
        return;
    }
    if let Err(error) = fs::remove_file(&live)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::error!("the longer list of sites stays in force: {error}");
    }
}

/// Replaces the organiser's added sites (`set_allowed_sites`) while the machine runs. `reload`
/// checks the proxy's configuration and makes the proxy read it. When anything fails, the old list
/// is put back and nothing is saved.
///
/// # Errors
/// What failed, for the log.
pub fn apply_allowed_sites(
    root: &Root,
    settings: &Settings,
    sites: &[String],
    reload: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    validate_allowed_sites(sites).map_err(|e| e.to_string())?;
    let saved = serde_json::to_vec(sites).expect("a list of names serializes");
    let replacement = saved_replacement(root);
    change_proxy(
        root,
        || write_allowlist(root, settings, sites, replacement.list()),
        reload,
        || write(root, SAVED, &saved, 0o644),
    )
}

/// `replace_allowed_sites` (`Some`) and `reset_allowed_sites` (`None`) while the machine runs.
/// Like [`apply_allowed_sites`], a failure leaves the list that was in force.
///
/// # Errors
/// What failed, for the log.
pub fn apply_replacement(
    root: &Root,
    settings: &Settings,
    replacement: Option<&[String]>,
    reload: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    if let Some(sites) = replacement {
        validate_allowed_sites(sites).map_err(|e| e.to_string())?;
    }
    change_proxy(
        root,
        || write_allowlist(root, settings, &saved_sites(root), replacement),
        reload,
        || match replacement {
            Some(sites) => {
                let saved = serde_json::to_vec(sites).expect("a list of names serializes");
                write(root, REPLACED, &saved, 0o644)
            }
            None => match fs::remove_file(root.path(REPLACED)) {
                Err(e) if e.kind() != ErrorKind::NotFound => {
                    Err(Error::io("removing the saved list of sites", e))
                }
                _ => Ok(()),
            },
        },
    )
}

fn change_proxy(
    root: &Root,
    change: impl FnOnce() -> Result<(), Error>,
    reload: &dyn Fn() -> Result<(), String>,
    save: impl FnOnce() -> Result<(), Error>,
) -> Result<(), String> {
    let before = live_list(root).map_err(|e| e.to_string())?;
    // Reloaded also when the file holds this list already: an earlier run may have stopped between
    // writing it and the reload.
    let proxy_has_new = std::cell::Cell::new(false);
    let result = change()
        .map_err(|e| e.to_string())
        .and_then(|()| reload())
        .inspect(|()| proxy_has_new.set(true))
        // Saved only once the proxy has it: the heartbeat reports the saved list.
        .and_then(|()| save().map_err(|e| e.to_string()));
    if result.is_err() {
        let restored = match &before {
            Some(list) => write(root, SQUID_ALLOWLIST, list.as_bytes(), 0o644),
            None => fs::remove_file(root.path(SQUID_ALLOWLIST))
                .map_err(|e| Error::io("removing the new allowlist", e)),
        };
        if let Err(error) = restored.map_err(|e| e.to_string()).and_then(|()| reload()) {
            tracing::error!("the proxy did not take the old list of sites back: {error}");
            // The proxy runs the new list from memory and a file put back does not change that: the
            // list a failed command was meant to remove must not stay allowed. One more try with the
            // old list; if it fails too, without a list the next reload blocks everything.
            if proxy_has_new.get() && reload().is_err() {
                block_every_site(root);
                if let Err(error) = reload() {
                    tracing::error!("the proxy still allows the refused list of sites: {error}");
                }
            }
        }
    }
    result
}

fn live_list(root: &Root) -> Result<Option<String>, Error> {
    match fs::read_to_string(root.path(SQUID_ALLOWLIST)) {
        Ok(list) => Ok(Some(list)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io("reading the proxy's list", e)),
    }
}

/// Reported while the proxy's file does not hold the saved list. It is the hash of no list, so the
/// Hub sends its list again; leaving the field out would say the stick cannot take one.
const NOT_APPLIED: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The hash the heartbeat reports: of the saved list, and only while the proxy's file holds it.
#[must_use]
pub fn applied_sites_sha256(root: &Root, settings: &Settings) -> String {
    let sites = saved_sites(root);
    if holds(root, settings, &sites, saved_replacement(root).list()) {
        allowed_sites_sha256(&sites)
    } else {
        NOT_APPLIED.to_owned()
    }
}

fn holds(
    root: &Root,
    settings: &Settings,
    sites: &[String],
    replacement: Option<&[String]>,
) -> bool {
    matches!(
        (wanted(root, settings, sites, replacement), live_list(root)),
        (Ok(wanted), Ok(live)) if wanted == live
    )
}

/// What the heartbeat says about the proxy's list, or `None` on an image without a proxy, which
/// cannot take `replace_allowed_sites`.
#[must_use]
pub fn firewall(root: &Root, settings: &Settings) -> Option<Firewall> {
    if !root
        .path(SQUID_ALLOWLIST)
        .parent()
        .is_some_and(std::path::Path::is_dir)
    {
        return None;
    }
    let replaced_sha256 = match saved_replacement(root) {
        Replacement::None => None,
        Replacement::List(sites) if holds(root, settings, &saved_sites(root), Some(&sites)) => {
            Some(allowed_sites_sha256(&sites))
        }
        _ => Some(NOT_APPLIED.to_owned()),
    };
    Some(Firewall {
        allowed: live_list(root)
            .ok()
            .flatten()
            .and_then(|list| reported(&list)),
        replaced_sha256,
    })
}

/// The proxy's list as entries the organiser reads, or `None` when it is too long to send whole:
/// a cut list would be shown as the real one.
fn reported(list: &str) -> Option<Vec<String>> {
    let entries: BTreeSet<String> = list
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .flat_map(str::split_whitespace)
        .map(|domain| from_proxy_domain(&domain.to_ascii_lowercase()))
        .collect();
    let bytes: usize = entries.iter().map(|entry| entry.len() + 3).sum();
    (entries.len() <= MAX_ALLOWED_SITES && bytes <= MAX_REPORTED_BYTES)
        .then(|| entries.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::merged;

    #[test]
    fn nothing_covered_by_a_wildcard_stays_in_the_list() {
        let sites = [
            "*.example.org",
            "a.org",
            "*.sub.a.org",
            "x.sub.a.org",
            "b.org",
        ]
        .map(str::to_owned);
        let list = merged(
            "# c\n.Docs.example.org\nexample.org\n.b.org\nnotexample.org\n",
            &sites,
        );
        let domains: Vec<&str> = list.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            domains,
            [
                ".b.org",
                ".example.org",
                ".sub.a.org",
                "a.org",
                "notexample.org"
            ]
        );
    }
}

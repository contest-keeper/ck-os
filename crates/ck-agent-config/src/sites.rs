//! The organiser's extra allowed sites (`set_allowed_sites`). The list is saved on the stick and
//! added on top of the settings' list, or the image's own, at every boot and when a command comes.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;

use ck_protocol::{Settings, allowed_sites_sha256, to_proxy_domain, validate_allowed_sites};

use crate::apply::{
    GENERATED, SQUID_ALLOWLIST, allowlist, image_list, keep_image_copy, restore_image_copy, write,
};
use crate::error::Error;
use crate::root::Root;

/// The list as the Hub sent it.
const SAVED: &str = "/var/lib/ck/sites/allowed.json";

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
fn wanted(root: &Root, settings: &Settings, sites: &[String]) -> Result<Option<String>, Error> {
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

pub(crate) fn write_allowlist(
    root: &Root,
    settings: &Settings,
    sites: &[String],
) -> Result<(), Error> {
    // No sites chosen anywhere: keep the image's own list rather than block everything. A list
    // written for an earlier boot is replaced by the image's own, not kept.
    if sites.is_empty() && allowlist(settings).is_none() {
        tracing::warn!("no allowed sites in the settings; using the image's list");
        return restore_image_copy(root, SQUID_ALLOWLIST);
    }
    // Before the first change, so the image's list is never lost under the organiser's.
    keep_image_copy(root, SQUID_ALLOWLIST)?;
    match wanted(root, settings, sites)? {
        Some(list) => write(root, SQUID_ALLOWLIST, list.as_bytes(), 0o644),
        None => Ok(()),
    }
}

/// At boot: the list from the settings with the saved sites on top. No Hub is needed.
pub(crate) fn apply_saved(root: &Root, settings: &Settings) -> Result<(), Error> {
    write_allowlist(root, settings, &saved_sites(root))
}

/// Replaces the organiser's list while the machine runs. `reload` checks the proxy's configuration
/// and makes the proxy read it. When anything fails, the old list is put back and nothing is saved.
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
    let save = || write(root, SAVED, &saved, 0o644).map_err(|e| e.to_string());
    let before = live_list(root).map_err(|e| e.to_string())?;
    // Reloaded also when the file holds this list already: an earlier run may have stopped between
    // writing it and the reload.
    let result = write_allowlist(root, settings, sites)
        .map_err(|e| e.to_string())
        .and_then(|()| reload())
        // Saved only once the proxy has it: the heartbeat reports the saved list.
        .and_then(|()| save());
    if result.is_err() {
        let restored = match &before {
            Some(list) => write(root, SQUID_ALLOWLIST, list.as_bytes(), 0o644),
            None => fs::remove_file(root.path(SQUID_ALLOWLIST))
                .map_err(|e| Error::io("removing the new allowlist", e)),
        };
        if let Err(error) = restored.map_err(|e| e.to_string()).and_then(|()| reload()) {
            tracing::error!("the proxy did not take the old list of sites back: {error}");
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
    match (wanted(root, settings, &sites), live_list(root)) {
        (Ok(wanted), Ok(live)) if wanted == live => allowed_sites_sha256(&sites),
        _ => NOT_APPLIED.to_owned(),
    }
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

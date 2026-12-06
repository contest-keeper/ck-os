//! Signed settings.
//!
//! The settings file on the `CKCONFIG` partition can be edited by anyone who holds the stick, on any
//! PC. An image that carries public keys (`/etc/ck/config-public-keys`) therefore only takes a
//! settings file whose signature the Hub made (`config.json.sig`), and refuses anything else: an
//! edited file, an unsigned one, one signed with another key, and
//! one that is signed but made for another stick than the one that is already set up.
//!
//! A refused file is ignored. The stick goes on with the last settings it verified, which are kept
//! root-only on its own system partition, and says so in every heartbeat. A stick that never had
//! verified settings starts with the image's own defaults.

use std::fs::File;
use std::io::{ErrorKind, Read};

use ck_crypto::{CONFIG_SIGNATURE_FILE, ConfigVerifyingKey, parse_verifying_keys, verify_config};
use ck_protocol::{CONFIG_MOUNT_POINT, CONFIG_PUBLIC_KEYS_PATH, LocalDateTime};
use serde::Deserialize;

use crate::apply::write;
use crate::error::Error;
use crate::load::{Loaded, MAX_SETTINGS_BYTES, blocking_problems};
use crate::root::Root;

/// What the agent kept of the settings it applied at the last boot that could.
/// Persisted under `/var` so read-only and dm-verity roots keep it across reboots.
pub(crate) const APPLIED_COPY: &str = "/var/lib/ck/config/applied.json";
/// Detached Hub signature for [`APPLIED_COPY`], so offline edits on `CKSTATE` cannot forge fallback settings.
pub(crate) const APPLIED_SIGNATURE: &str = "/var/lib/ck/config/applied.json.sig";
/// Older images only wrote the copy under `/etc/ck`, which is kept as a fallback.
const FALLBACK_APPLIED_COPY: &str = "/etc/ck/config.json";

/// What the stick made of its settings file, for the heartbeat to report.
pub const TRUST_MARKER: &str = "/etc/ck/config.trust";

const MAX_SIGNATURE_BYTES: u64 = 4096;
const MAX_KEY_LIST_BYTES: u64 = 64 * 1024;

/// The keys an image trusts to sign settings. Only a development build may have none, and then it
/// takes a settings file as it is.
pub(crate) enum Keys {
    Unchecked,
    Trusted(Vec<ConfigVerifyingKey>),
}

/// What the stick made of its settings file at this boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// The file was signed by a trusted key and applied.
    Verified,
    /// A file was refused. This is the hash of the file that was refused.
    Rejected(String),
    /// The image carries no key, so the file was applied as it was.
    Unchecked,
    /// The settings file (or its partition) was not there. Nothing was applied from it; the stick goes on with the
    /// settings it applied before, if any. A deleted file must not read as `verified`.
    Missing,
}

impl Trust {
    fn marker_text(&self) -> String {
        match self {
            Self::Verified => "verified\n".to_owned(),
            Self::Rejected(sha256) => format!("rejected {sha256}\n"),
            Self::Unchecked => "unchecked\n".to_owned(),
            Self::Missing => "missing\n".to_owned(),
        }
    }
}

/// Marks the settings as missing when an earlier boot had recorded a trust, so the marker cannot keep saying
/// "verified" after the settings are gone. A stick that never had settings gets no marker.
///
/// # Errors
/// The errors of [`write_trust`].
pub fn mark_missing_if_recorded(root: &Root) -> Result<(), Error> {
    if root.path(TRUST_MARKER).exists() {
        write_trust(root, &Trust::Missing)?;
    }
    Ok(())
}

/// Keeps what the stick made of its settings, for the heartbeat.
///
/// # Errors
/// [`Error::Io`] when the marker cannot be written.
pub fn write_trust(root: &Root, trust: &Trust) -> Result<(), Error> {
    write(root, TRUST_MARKER, trust.marker_text().as_bytes(), 0o644)
}

fn read_limited(root: &Root, path: &str, limit: u64) -> Result<Option<Vec<u8>>, Error> {
    let file = match File::open(root.path(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(format!("opening {path}"), error)),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::io(format!("reading {path}"), error))?;
    if bytes.len() as u64 > limit {
        return Err(Error::SettingsTooLarge(limit));
    }
    Ok(Some(bytes))
}

/// Reads the key list of the image. A list that cannot be read as keys trusts nothing, so every
/// settings file is refused: a damaged list must not turn the check off. A release build without a
/// list is an error; only a build with the `unsigned-dev` feature takes settings unchecked (a build's
/// debug-assertions flag says nothing about whether it is a release image).
pub(crate) fn load_keys(root: &Root) -> Result<Keys, Error> {
    load_keys_with(root, !cfg!(feature = "unsigned-dev"))
}

fn load_keys_with(root: &Root, list_required: bool) -> Result<Keys, Error> {
    let Some(bytes) = read_limited(root, CONFIG_PUBLIC_KEYS_PATH, MAX_KEY_LIST_BYTES)? else {
        return if list_required {
            Err(Error::KeysMissing(CONFIG_PUBLIC_KEYS_PATH.to_owned()))
        } else {
            Ok(Keys::Unchecked)
        };
    };
    match parse_verifying_keys(&String::from_utf8_lossy(&bytes)) {
        Ok(keys) => Ok(Keys::Trusted(keys)),
        Err(error) => {
            tracing::error!(
                "the key list of this image is not valid ({error}); no settings file can be accepted"
            );
            Ok(Keys::Trusted(Vec::new()))
        }
    }
}

fn rejected(raw: &[u8], reason: impl Into<String>) -> Error {
    Error::SettingsRejected {
        sha256: ck_crypto::sha256_hex(raw),
        reason: reason.into(),
    }
}

/// Checks the exact bytes of a settings file against the signature next to it. This runs before
/// anything is read out of the file, so nothing in a refused file reaches the system.
pub(crate) fn verify(
    root: &Root,
    raw: &[u8],
    keys: &[ConfigVerifyingKey],
) -> Result<Vec<u8>, Error> {
    let path = format!("{CONFIG_MOUNT_POINT}/{CONFIG_SIGNATURE_FILE}");
    let Some(sig) = read_limited(root, &path, MAX_SIGNATURE_BYTES)? else {
        return Err(rejected(raw, "the settings are not signed"));
    };
    verify_bytes(raw, &sig, keys)?;
    Ok(sig)
}

fn verify_bytes(raw: &[u8], sig: &[u8], keys: &[ConfigVerifyingKey]) -> Result<(), Error> {
    let text = std::str::from_utf8(sig).map_err(|_| rejected(raw, "the signature is not text"))?;
    verify_config(keys, raw, text).map_err(|error| rejected(raw, error.to_string()))
}

#[derive(Deserialize)]
struct Head {
    stick_id: String,
    /// Text, so a file that is damaged here still gets the stick check; the protocol's own parser reads it below.
    #[serde(default)]
    created_at: String,
}

/// Whether `new` is an earlier time than `old`. The protocol's parser reads the forms the Hub may write (a space
/// for the `T`, spaces around it, no seconds). A time that cannot be read, or none (an older Hub), is not compared:
/// the settings themselves are refused later if it is damaged.
fn is_older(new: &str, old: &str) -> bool {
    match (new.parse::<LocalDateTime>(), old.parse::<LocalDateTime>()) {
        // To the minute: some files carry seconds and some do not, and a file saved again within the minute is not older.
        (Ok(new), Ok(old)) => new.to_string()[..16] < old.to_string()[..16],
        _ => false,
    }
}

struct AppliedCopy {
    raw: Vec<u8>,
    signature: Option<Vec<u8>>,
}

fn read_applied_copy(root: &Root, keys: &Keys) -> Result<Option<AppliedCopy>, Error> {
    if let Some(raw) = read_limited(root, APPLIED_COPY, MAX_SETTINGS_BYTES)? {
        if let Keys::Trusted(list) = keys {
            let Some(sig) = read_limited(root, APPLIED_SIGNATURE, MAX_SIGNATURE_BYTES)? else {
                tracing::error!(
                    "the persistent applied settings copy has no signature; ignoring it"
                );
                return Ok(None);
            };
            if let Err(error) = verify_bytes(&raw, &sig, list) {
                tracing::error!(
                    "the persistent applied settings copy failed signature verification ({error}); ignoring it"
                );
                return Ok(None);
            }
            return Ok(Some(AppliedCopy {
                raw,
                signature: Some(sig),
            }));
        }
        return Ok(Some(AppliedCopy {
            raw,
            signature: None,
        }));
    }
    let Some(raw) = read_limited(root, FALLBACK_APPLIED_COPY, MAX_SETTINGS_BYTES)? else {
        return Ok(None);
    };
    Ok(Some(AppliedCopy {
        raw,
        signature: None,
    }))
}

/// Refuses a settings file made for another stick than the one already set up here. A valid file of
/// another stick (a practice stick's, say) would otherwise pass the signature. A stick that has no
/// applied settings yet takes any signed file, and writing a stick again starts from a fresh system.
/// An older signed file of the same stick is refused too: a contestant could otherwise put back an earlier
/// (valid, signed) file with fewer restrictions or other sites.
pub(crate) fn same_stick(
    root: &Root,
    raw: &[u8],
    keys: &[ConfigVerifyingKey],
) -> Result<(), Error> {
    let Ok(new) = serde_json::from_slice::<Head>(raw) else {
        return Ok(());
    };
    let keys = Keys::Trusted(keys.to_vec());
    let Some(applied) = read_applied_copy(root, &keys)? else {
        return Ok(());
    };
    match serde_json::from_slice::<Head>(&applied.raw) {
        Ok(old) if old.stick_id != new.stick_id => {
            Err(rejected(raw, "the settings are signed for another stick"))
        }
        Ok(old) if is_older(&new.created_at, &old.created_at) => Err(rejected(
            raw,
            "the settings are older than the ones applied",
        )),
        _ => Ok(()),
    }
}

/// The settings the agent applied at the last boot that could: what a refused file is replaced by.
/// `None` for a stick that never applied any.
///
/// # Errors
/// [`Error`] when the copy cannot be read.
pub fn load_last_good(root: &Root) -> Result<Option<Loaded>, Error> {
    let keys = load_keys(root)?;
    let Some(applied) = read_applied_copy(root, &keys)? else {
        return Ok(None);
    };
    // A damaged copy or enrolment key file is "no last good", not a failure: the boot goes on with the
    // image's defaults and says so, instead of stopping.
    let config = match crate::enrolment::resolve(root, &applied.raw, false) {
        Ok((config, _)) => config,
        Err(error) => {
            tracing::error!("the last verified settings cannot be used ({error})");
            return Ok(None);
        }
    };
    if !blocking_problems(&config).is_empty() {
        return Ok(None);
    }
    let sha256 = ck_crypto::sha256_hex(&applied.raw);
    Ok(Some(Loaded {
        config,
        raw: applied.raw,
        sha256,
        verified: applied.signature.is_some(),
        signature: applied.signature,
    }))
}

/// The settings to apply at this boot and what the stick made of its settings file.
pub struct Booted {
    pub loaded: Loaded,
    pub trust: Trust,
}

/// Reads the settings for this boot. A file the image refuses is replaced by the last settings that
/// were verified, when there are any; without them the refusal is the error.
///
/// # Errors
/// [`Error::SettingsRejected`] when the file was refused and nothing verified came before it, and
/// the errors of [`crate::load`] otherwise.
pub fn load_for_boot(root: &Root) -> Result<Booted, Error> {
    match crate::load::load(root) {
        Ok(loaded) => {
            let trust = if loaded.verified {
                Trust::Verified
            } else {
                Trust::Unchecked
            };
            Ok(Booted { loaded, trust })
        }
        Err(Error::SettingsRejected { sha256, reason }) => match load_last_good(root)? {
            Some(loaded) => {
                tracing::error!(
                    "the settings file was refused ({reason}); keeping the last verified settings"
                );
                Ok(Booted {
                    loaded,
                    trust: Trust::Rejected(sha256),
                })
            }
            None => Err(Error::SettingsRejected { sha256, reason }),
        },
        // Without the file the boot-time steps (USB block, Bluetooth, allowed sites) still run from what was verified
        // before, so deleting the file or the partition cannot be used to skip them.
        // An applied copy that is damaged is no better than none: the boot reports the settings as missing, and the
        // caller records that, so the trust marker never keeps an earlier "verified".
        Err(Error::SettingsMissing(path)) => match load_last_good(root) {
            Ok(Some(loaded)) => {
                tracing::error!("no settings at {path}; keeping the last verified settings");
                Ok(Booted {
                    loaded,
                    trust: Trust::Missing,
                })
            }
            Ok(None) => Err(Error::SettingsMissing(path)),
            Err(error) => {
                tracing::error!(
                    "no settings at {path} and the last verified settings cannot be used: {error}"
                );
                Err(Error::SettingsMissing(path))
            }
        },
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_key_list_is_fatal_when_it_is_required() {
        let dir = tempfile::tempdir().expect("dir");
        let root = Root::new(dir.path());
        assert!(matches!(
            load_keys_with(&root, true),
            Err(Error::KeysMissing(_))
        ));
        assert!(matches!(load_keys_with(&root, false), Ok(Keys::Unchecked)));
    }

    #[test]
    fn times_are_compared_as_times_whatever_form_the_hub_wrote() {
        let applied = "2026-11-12T09:00";
        for older in [
            "2026-11-12T08:59",
            "2026-11-12 08:59:59",
            " 2026-11-12T08:59 ",
            "2026-11-11T23:59",
        ] {
            assert!(is_older(older, applied), "{older}");
        }
        for taken in [
            "2026-11-12T09:00",
            "2026-11-12 09:00:00",
            " 2026-11-12 09:00 ",
            "2026-11-12T09:01",
            "2026-11-12T09:00:00",
            "2026-11-13T00:00",
            "",
            "yesterday",
            "2026-13-40T99:99",
        ] {
            assert!(!is_older(taken, applied), "{taken}");
        }
        assert!(
            !is_older("2026-11-12T09:00", "2026-11-12T09:00:30"),
            "same minute"
        );
        assert!(is_older("2026-11-12T08:59:59", "2026-11-12T09:00:30"));
        assert!(!is_older("2026-11-12T08:00", ""), "no applied time");
        assert!(
            !is_older("2026-11-12T08:00", "garbage"),
            "damaged applied time"
        );
    }
}

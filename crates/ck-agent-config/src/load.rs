use std::fs::File;
use std::io::{ErrorKind, Read};

use ck_protocol::{CONFIG_FILE, CONFIG_MOUNT_POINT, Problem, StickConfig};

use crate::error::Error;
use crate::root::Root;
use crate::trust::{self, Keys};

/// A real settings file is a few kilobytes; the partition is not trusted to say how big it is.
pub(crate) const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

/// The problems that stop a settings file from being used. A Hub address in plain http is not one:
/// the uplink refuses to send to it, and the rest of the settings, with local events and
/// recordings, must keep working.
#[must_use]
pub fn blocking_problems(config: &StickConfig) -> Vec<Problem> {
    let mut problems = config.validate();
    problems.retain(|problem| !matches!(problem, Problem::ApiUrlNotSecure(_)));
    problems
}

/// The settings read from the stick, checked and ready to apply.
pub struct Loaded {
    pub config: StickConfig,
    /// The file exactly as read, kept so its hash and the root-only copy match it byte for byte.
    pub raw: Vec<u8>,
    pub sha256: String,
    /// Whether the settings were checked against the Hub's signature. An image that carries no key
    /// takes its settings as they are.
    pub verified: bool,
    /// Detached Hub signature when verified, persisted with the applied copy across reboots.
    pub(crate) signature: Option<String>,
}

impl std::fmt::Debug for Loaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Loaded")
            .field("stick_id", &self.config.stick_id)
            .field("sha256", &self.sha256)
            .finish_non_exhaustive()
    }
}

/// Reads and validates `/ck-config/config.json`. A stick without it is
/// [`Error::SettingsMissing`], which callers treat differently from a bad file.
pub fn load(root: &Root) -> Result<Loaded, Error> {
    let keys = trust::load_keys(root)?;
    load_from(root, &format!("{CONFIG_MOUNT_POINT}/{CONFIG_FILE}"), &keys)
}

/// Computes the lowercase SHA-256 hex digest and byte count read from `reader` after `prefix`.
pub fn sha256_hex_reader(prefix: &[u8], reader: &mut impl Read) -> std::io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(prefix);
    let mut chunk = [0_u8; 16 * 1024];
    let mut read_bytes = 0_u64;
    loop {
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        hasher.update(&chunk[..count]);
        read_bytes += count as u64;
    }
    Ok((hex::encode(hasher.finalize()), read_bytes))
}

/// The digest of a whole file whose first bytes are already in `head`, read on in small pieces so a huge
/// file is never held in memory.
fn whole_file_sha256(head: &[u8], rest: &mut File) -> Result<String, Error> {
    sha256_hex_reader(head, rest)
        .map(|(digest, _)| digest)
        .map_err(|e| Error::io("reading the settings file", e))
}

fn load_from(root: &Root, path: &str, keys: &Keys) -> Result<Loaded, Error> {
    let mut file = match File::open(root.path(path)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(Error::SettingsMissing(path.to_owned()));
        }
        Err(e) => return Err(Error::io(format!("opening {path}"), e)),
    };
    let mut raw = Vec::new();
    file.by_ref()
        .take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| Error::io(format!("reading {path}"), e))?;
    if raw.len() as u64 > MAX_SETTINGS_BYTES {
        // With a key list the file is refused like any other bad one, so the heartbeat reports it and
        // the last verified settings stay. Without one (a development build) it is a plain error.
        return Err(if matches!(keys, Keys::Trusted(_)) {
            Error::SettingsRejected {
                sha256: whole_file_sha256(&raw, &mut file)?,
                reason: format!("the settings file is larger than {MAX_SETTINGS_BYTES} bytes"),
            }
        } else {
            Error::SettingsTooLarge(MAX_SETTINGS_BYTES)
        });
    }
    // Before anything is read out of the file: a refused file reaches nothing.
    let signature = if let Keys::Trusted(list) = keys {
        let sig = trust::verify(root, &raw, list)?;
        trust::same_stick(root, &raw, list)?;
        Some(sig)
    } else {
        None
    };
    let config = crate::enrolment::resolve(root, &raw, true)?.0;
    let problems = blocking_problems(&config);
    if !problems.is_empty() {
        return Err(Error::SettingsInvalid(problems));
    }
    let sha256 = ck_crypto::sha256_hex(&raw);
    Ok(Loaded {
        config,
        raw,
        sha256,
        verified: signature.is_some(),
        signature,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::sha256_hex_reader;

    #[test]
    fn sha256_hex_reader_hashes_prefix_and_counts_reader_bytes() {
        let mut rest = Cursor::new(b"world");
        let (digest, read_bytes) = sha256_hex_reader(b"hello ", &mut rest).expect("digest");
        assert_eq!(read_bytes, 5);
        assert_eq!(digest, ck_crypto::sha256_hex(b"hello world"));
    }
}

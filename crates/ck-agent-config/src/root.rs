use std::path::{Path, PathBuf};

use crate::error::Error;

/// The folder that stands for `/`.
#[derive(Debug, Clone)]
pub struct Root(PathBuf);

impl Root {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    /// Whether this is the machine's real `/`, not a folder used in a test.
    #[must_use]
    pub fn is_real_root(&self) -> bool {
        self.0 == Path::new("/")
    }

    /// The real location of an absolute path such as `/etc/ck/config.json`.
    pub(crate) fn path(&self, absolute: &str) -> PathBuf {
        self.0.join(absolute.trim_start_matches('/'))
    }
}

/// Removes a file below `root`. A missing file is not an error.
pub(crate) fn remove(root: &Root, absolute: &str) -> Result<(), Error> {
    match std::fs::remove_file(root.path(absolute)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(format!("removing {absolute}"), e)),
    }
}

/// Reads a UTF-8 file relative to `root` and returns its trimmed contents, if readable.
#[must_use]
pub fn read_trimmed(root: &Path, relative: &str) -> Option<String> {
    let text = std::fs::read_to_string(root.join(relative)).ok()?;
    Some(text.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{Root, read_trimmed, remove};

    #[test]
    fn read_trimmed_trims_whitespace_and_ignores_missing() {
        let dir = TempDir::new().expect("temp dir");
        assert_eq!(read_trimmed(dir.path(), "missing"), None);
        fs::write(dir.path().join("present"), "  hello world \n").expect("write");
        assert_eq!(
            read_trimmed(dir.path(), "present"),
            Some("hello world".to_owned())
        );
    }

    #[test]
    fn remove_deletes_existing_and_tolerates_missing() {
        let dir = TempDir::new().expect("temp dir");
        let root = Root::new(dir.path());
        remove(&root, "/absent").expect("missing ok");
        fs::write(dir.path().join("present"), b"x").expect("write");
        remove(&root, "/present").expect("remove ok");
        assert!(!dir.path().join("present").exists());
    }
}

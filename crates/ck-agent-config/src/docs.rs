//! Prepares the signed offline library before the desktop starts. The mount service publishes only a complete tree.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};

use ck_protocol::{CONFIG_MOUNT_POINT, MAX_DOCS_ARCHIVE_BYTES};

use crate::apply::write;
use crate::error::Error;
use crate::load::{Loaded, sha256_hex_reader};
use crate::root::{Root, remove};

pub(crate) const INDEX_URL: &str = "file:///opt/ck-docs/index.html";
const READY: &str = "/run/ck/docs-ready";
const STORE: &str = "/var/lib/ck/docs";
const HOW_TO: &[u8] = include_bytes!("../../../image/keeper/rootfs/opt/ck-docs/how-to.html");
// Across all selected packages. The protected 8 GiB image leaves about 1.2 GiB for its state partition.
const MAX_EXPANDED_BYTES: u64 = 768 * 1024 * 1024;
const MAX_TREE_ENTRIES: usize = 32_768;
const MAX_TAR_OVERHEAD: u64 = 32 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 1_024;
const MAX_PATH_DEPTH: usize = 32;
const MAX_EXTENDED_HEADER_BYTES: u64 = 8 * 1024;

struct Package {
    name: String,
    archive: File,
}

#[derive(Default)]
struct Limits {
    bytes: u64,
    headers: usize,
}

pub fn clear_docs_ready(root: &Root) -> Result<(), Error> {
    remove(root, READY)
}

pub fn apply_docs(root: &Root, config: &Loaded) -> Result<(), Error> {
    if !config.verified || config.config.settings.docs.is_empty() {
        return clear_docs_cache(root);
    }
    prepare(root, config)
        .map_err(|error| Error::io("verifying the offline documentation", error))?;
    write(root, READY, b"1\n", 0o644)
}

/// Frees the cached library when no verified docs are selected, so it cannot starve the recorder
/// of CKSTATE space (the cache may hold up to 768 MiB of about 1.2 GiB).
pub fn clear_docs_cache(root: &Root) -> Result<(), Error> {
    clear_cache(root).map_err(|error| Error::io("clearing the offline documentation cache", error))
}

fn clear_cache(root: &Root) -> io::Result<()> {
    // CKSTATE may be edited offline: never delete through a changed ancestor.
    for ancestor in ["/var", "/var/lib", "/var/lib/ck", STORE] {
        let path = root.path(ancestor);
        match fs::symlink_metadata(&path) {
            Ok(_) => check_directory(&path, root.is_real_root(), None)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    let store = root.path(STORE);
    let current = store.join("current");
    // Never delete a tree that is already mounted under /opt/ck-docs.
    let staging = clear_tree(&store.join("staging"));
    if root.is_real_root() && is_published(root, &current)? {
        return staging;
    }
    clear_tree(&current).and(staging)
}

fn prepare(root: &Root, config: &Loaded) -> io::Result<()> {
    let settings = &config.config.settings;
    let mut packages = Vec::new();
    for package in &settings.docs {
        // Settings validation ties the package to exactly one generated CKCONFIG file name.
        let file = settings
            .files
            .iter()
            .find(|file| file.name == package.file)
            .ok_or_else(|| invalid("the package has no matching file"))?;
        if matches!(
            package.name.as_str(),
            "" | "." | ".." | "index.html" | "how-to.html"
        ) || !package
            .name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
            || package.size > MAX_DOCS_ARCHIVE_BYTES
        {
            return Err(invalid("the package name or size is out of bounds"));
        }
        let source = root.path(&format!("{CONFIG_MOUNT_POINT}/{}", file.stored));
        let meta = fs::symlink_metadata(&source)?;
        if !meta.is_file() || meta.len() != package.size {
            return Err(invalid("the archive does not match the signed size"));
        }
        let mut archive = File::open(source)?;
        let (digest, size) = sha256_hex_reader(&[], &mut (&mut archive).take(package.size + 1))?;
        if size != package.size || digest != package.sha256 {
            return Err(invalid(
                "the archive does not match the signed size or SHA-256",
            ));
        }
        packages.push(Package {
            name: package.name.clone(),
            archive,
        });
    }

    let store = root.path(STORE);
    // CKSTATE may be edited offline. Never follow a changed ancestor to an unrelated directory.
    for ancestor in ["/var", "/var/lib", "/var/lib/ck"] {
        let path = root.path(ancestor);
        if !root.is_real_root() && !path.exists() {
            fs::create_dir(&path)?;
        }
        check_directory(&path, root.is_real_root(), None)?;
    }
    create_directory(&store, 0o700)?;
    check_directory(&store, root.is_real_root(), Some(0o700))?;
    let current = store.join("current");
    let staging = store.join("staging");
    if root.is_real_root() && is_published(root, &current)? {
        return Err(invalid("the offline library is already mounted"));
    }
    clear_tree(&staging)?;

    // A cached tree is checked against the signed archive again, including its names, bytes and modes.
    if build_library(&current, &mut packages, true, root.is_real_root()).is_ok() {
        return Ok(());
    }
    // On the smallest CKSTATE there is room for one full library. At this point nothing is
    // mounted and all archive sizes and hashes matched, so discard the unusable cache before staging.
    clear_tree(&current)?;
    create_directory(&staging, 0o755)?;
    let result = build_library(&staging, &mut packages, false, root.is_real_root());
    if let Err(error) = result {
        let _ = clear_tree(&staging);
        return Err(error);
    }
    // Nothing sees the directory until the later mount service observes the ready file.
    fs::rename(&staging, &current)
}

#[cfg(unix)]
fn is_published(root: &Root, current: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let Ok(current) = fs::symlink_metadata(current) else {
        return Ok(false);
    };
    let visible = fs::symlink_metadata(root.path("/opt/ck-docs"))?;
    Ok(current.dev() == visible.dev() && current.ino() == visible.ino())
}

#[cfg(not(unix))]
fn is_published(_root: &Root, _current: &Path) -> io::Result<bool> {
    Ok(false)
}

fn build_library(
    path: &Path,
    packages: &mut [Package],
    cached: bool,
    real: bool,
) -> io::Result<()> {
    check_directory(path, real, Some(0o755))?;
    let mut limits = Limits::default();
    let mut paths = HashSet::new();
    let mut page = String::from(
        "<!doctype html>\n<html lang=\"en\"><meta charset=\"utf-8\"><title>Documentation</title>\n<h1>Documentation</h1><ul>\n",
    );
    for package in packages {
        let folder = Path::new(&package.name);
        directory(path, folder, &mut paths, cached, real)?;
        package.archive.rewind()?;
        let mut files = Vec::new();
        archive_entries(
            &mut package.archive,
            &mut limits,
            |relative, is_dir, size, data| {
                let target = folder.join(relative);
                let parent = if is_dir {
                    target.as_path()
                } else {
                    target.parent().unwrap_or(folder)
                };
                directory(path, parent, &mut paths, cached, real)?;
                if !is_dir {
                    insert_path(&mut paths, &target)?;
                    write_entry(&path.join(&target), data, size, cached, real)?;
                    files.push(relative.to_path_buf());
                }
                Ok(())
            },
        )?;
        if files.is_empty() {
            return Err(invalid("the archive has no files"));
        }
        let entry = if files.iter().any(|file| file == Path::new("index.html")) {
            Path::new("index.html")
        } else if files.len() == 1 {
            &files[0]
        } else {
            Path::new("")
        };
        let href = url_path(&folder.join(entry));
        writeln!(page, "<li><a href=\"{href}\">{}</a></li>", package.name)
            .expect("a string write works");
        let attribution = folder.join("ATTRIBUTION.html");
        if paths.contains(&attribution) {
            writeln!(
                page,
                "<li><a href=\"{}\">{} attribution</a></li>",
                url_path(&attribution),
                package.name
            )
            .expect("a string write works");
        }
    }
    page.push_str("</ul><p><a href=\"how-to.html\">How to / Cum se folosește</a></p></html>\n");
    insert_path(&mut paths, Path::new("index.html"))?;
    write_entry(
        &path.join("index.html"),
        &mut page.as_bytes(),
        page.len() as u64,
        cached,
        real,
    )?;
    insert_path(&mut paths, Path::new("how-to.html"))?;
    write_entry(
        &path.join("how-to.html"),
        &mut &HOW_TO[..],
        HOW_TO.len() as u64,
        cached,
        real,
    )?;
    if cached {
        check_no_extra_paths(path, Path::new(""), &paths)?;
    }
    Ok(())
}

fn archive_entries<R: Read>(
    source: R,
    limits: &mut Limits,
    mut entry: impl FnMut(&Path, bool, u64, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    let mut decoder = zstd::stream::read::Decoder::new(source)?;
    decoder.window_log_max(26)?;
    let mut stream = decoder.take(MAX_EXPANDED_BYTES - limits.bytes + MAX_TAR_OVERHEAD + 1);
    let mut archive = tar::Archive::new(&mut stream);
    let mut long_path = None;
    let mut seen = HashSet::new();
    for member in archive.entries()?.raw(true) {
        limits.headers += 1;
        if limits.headers > MAX_TREE_ENTRIES {
            return Err(invalid("too many archive entries"));
        }
        let mut member = member?;
        let kind = member.header().entry_type();
        if member.header().mode()? & 0o7000 != 0 {
            return Err(invalid("special permission bits are not allowed"));
        }
        // Raw iteration lets us bound PAX and GNU name records before the parser buffers them.
        if kind.is_pax_local_extensions() || kind.is_gnu_longname() {
            if long_path.is_some() || member.size() > MAX_EXTENDED_HEADER_BYTES {
                return Err(invalid("unexpected or oversized archive name record"));
            }
            let mut stored = Vec::new();
            if kind.is_gnu_longname() {
                member.read_to_end(&mut stored)?;
                if stored.last() == Some(&0) {
                    stored.pop();
                }
            } else if let Some(fields) = member.pax_extensions()? {
                for field in fields {
                    let field = field?;
                    match field.key_bytes() {
                        b"path" if stored.is_empty() => {
                            stored.extend_from_slice(field.value_bytes());
                        }
                        b"mtime" | b"atime" | b"ctime" => {}
                        _ => return Err(invalid("unsupported archive extension")),
                    }
                }
            }
            long_path = Some(stored);
            continue;
        }
        if !kind.is_file() && !kind.is_dir() {
            return Err(invalid(
                "archive entries must be regular files or directories",
            ));
        }
        let special = long_path.take().filter(|name| !name.is_empty());
        let path = match special {
            Some(name) => archive_path(&name)?,
            None => archive_path(&member.path_bytes())?,
        };
        if path.as_os_str().is_empty() && kind.is_dir() && member.size() == 0 {
            continue;
        }
        if path.as_os_str().is_empty() || !seen.insert(path.clone()) {
            return Err(invalid("empty or duplicate archive path"));
        }
        let size = member.size();
        if (kind.is_dir() && size != 0) || size > MAX_EXPANDED_BYTES - limits.bytes {
            return Err(invalid("the archive expands beyond the allowed size"));
        }
        limits.bytes += size;
        entry(&path, kind.is_dir(), size, &mut member)?;
    }
    if long_path.is_some() {
        return Err(invalid("an archive name record has no entry"));
    }
    // A tar reader stops at its first zero block. Finish validation of the zstd stream and tar padding.
    let mut padding = [0; 8192];
    let mut padding_bytes = 0;
    loop {
        let count = stream.read(&mut padding)?;
        if count == 0 {
            break;
        }
        if padding[..count].iter().any(|byte| *byte != 0) {
            return Err(invalid("the archive has data after its end"));
        }
        padding_bytes += count;
    }
    if stream.limit() == 0 {
        return Err(invalid("the archive stream exceeded its expansion limit"));
    }
    if padding_bytes < 512 {
        return Err(invalid("the archive is missing its end blocks"));
    }
    Ok(())
}

fn archive_path(bytes: &[u8]) -> io::Result<PathBuf> {
    let name = std::str::from_utf8(bytes).map_err(|error| invalid(error.to_string()))?;
    if name.len() > MAX_PATH_BYTES || name.contains('\\') || name.chars().any(char::is_control) {
        return Err(invalid("the archive path is out of bounds"));
    }
    let mut path = PathBuf::new();
    for (depth, component) in Path::new(name).components().enumerate() {
        match component {
            Component::CurDir => {}
            Component::Normal(value) if depth < MAX_PATH_DEPTH => path.push(value),
            _ => {
                return Err(invalid(
                    "the archive path must stay inside the documentation tree",
                ));
            }
        }
    }
    Ok(path)
}

fn directory(
    path: &Path,
    relative: &Path,
    paths: &mut HashSet<PathBuf>,
    cached: bool,
    real: bool,
) -> io::Result<()> {
    let mut parent = PathBuf::new();
    for component in relative.components() {
        parent.push(component);
        if paths.contains(&parent) {
            continue;
        }
        let folder = path.join(&parent);
        if !cached {
            create_directory(&folder, 0o755)?;
        }
        check_directory(&folder, real, Some(0o755))?;
        insert_path(paths, &parent)?;
    }
    Ok(())
}

fn insert_path(paths: &mut HashSet<PathBuf>, path: &Path) -> io::Result<()> {
    if paths.len() >= MAX_TREE_ENTRIES || !paths.insert(path.to_path_buf()) {
        return Err(invalid("too many or conflicting documentation paths"));
    }
    Ok(())
}

fn write_entry(
    path: &Path,
    data: &mut dyn Read,
    size: u64,
    cached: bool,
    real: bool,
) -> io::Result<()> {
    if cached {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || !allowed_metadata(&meta, real, Some(0o644)) {
            return Err(invalid("cached documentation is not a plain file"));
        }
        let expected = sha256_hex_reader(&[], &mut data.take(size + 1))?;
        if meta.len() != size
            || expected.1 != size
            || sha256_hex_reader(&[], &mut File::open(path)?.take(size + 1))? != expected
        {
            return Err(invalid(
                "cached documentation no longer matches the signed archive",
            ));
        }
    } else {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = options.open(path)?;
        set_permissions(path, 0o644)?;
        if io::copy(data, &mut file)? != size {
            return Err(invalid("the archived file is truncated"));
        }
    }
    Ok(())
}

fn check_no_extra_paths(root: &Path, relative: &Path, paths: &HashSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let child = relative.join(entry.file_name());
        if !paths.contains(&child) {
            return Err(invalid(
                "an unlisted path is present in cached documentation",
            ));
        }
        if entry.file_type()?.is_dir() {
            check_no_extra_paths(root, &child, paths)?;
        }
    }
    Ok(())
}

fn create_directory(path: &Path, mode: u32) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => set_permissions(path, mode),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn check_directory(path: &Path, real: bool, mode: Option<u32>) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || !allowed_metadata(&meta, real, mode) {
        return Err(invalid(
            "the documentation directory is not a root-owned plain directory",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn allowed_metadata(meta: &fs::Metadata, real: bool, mode: Option<u32>) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    (!real || (meta.uid() == 0 && meta.gid() == 0))
        && mode.is_none_or(|wanted| meta.mode() & 0o7777 == wanted)
}

#[cfg(not(unix))]
fn allowed_metadata(_meta: &fs::Metadata, _real: bool, _mode: Option<u32>) -> bool {
    true
}

#[cfg(unix)]
fn set_permissions(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_permissions(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

fn clear_tree(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn url_path(path: &Path) -> String {
    let mut url = String::new();
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"/.-_".contains(&byte) {
            url.push(char::from(byte));
        } else {
            write!(url, "%{byte:02X}").expect("a string write works");
        }
    }
    url
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_member(path: &str, kind: tar::EntryType, mode: u32, data: &[u8]) -> Vec<u8> {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        let mut bytes = header.as_bytes().to_vec();
        bytes.extend(data);
        bytes.resize(bytes.len().next_multiple_of(512), 0);
        bytes
    }

    fn compressed(mut tar: Vec<u8>) -> Vec<u8> {
        tar.extend([0; 1024]);
        zstd::stream::encode_all(tar.as_slice(), 1).expect("compress")
    }

    fn package(dir: &Path, name: &str, blob: &[u8]) -> Package {
        let path = dir.join(format!("{name}.zst"));
        fs::write(&path, blob).expect("test archive");
        Package {
            name: name.into(),
            archive: File::open(path).expect("archive handle"),
        }
    }

    #[test]
    fn preserves_curated_index_and_links_a_standalone_file() {
        let dir = tempfile::tempdir().expect("directory");
        let tree = dir.path().join("tree");
        create_directory(&tree, 0o755).expect("staging tree");
        let entry = b"<a href='inner/page.html'>inside</a>";
        let curated = compressed(
            [
                tar_member("./", tar::EntryType::Directory, 0o755, b""),
                tar_member("./index.html", tar::EntryType::Regular, 0o644, entry),
                tar_member("inner/page.html", tar::EntryType::Regular, 0o777, b"page"),
            ]
            .concat(),
        );
        let wrapped = compressed(tar_member(
            "./Contest Notes.txt",
            tar::EntryType::Regular,
            0o644,
            b"notes",
        ));
        let mut packages = [
            package(dir.path(), "curated", &curated),
            package(dir.path(), "contest-notes", &wrapped),
        ];
        build_library(&tree, &mut packages, false, false).expect("staged library");
        assert_eq!(fs::read(tree.join("curated/index.html")).unwrap(), entry);
        let index = fs::read_to_string(tree.join("index.html")).unwrap();
        assert!(index.contains("href=\"curated/index.html\""));
        assert!(index.contains("href=\"contest-notes/Contest%20Notes.txt\""));
        assert!(index.contains("href=\"how-to.html\""));
        build_library(&tree, &mut packages, true, false).expect("the same cache is valid");
        fs::write(tree.join("curated/inner/page.html"), b"edit").unwrap();
        assert!(build_library(&tree, &mut packages, true, false).is_err());
        fs::write(tree.join("curated/inner/page.html"), b"page").unwrap();
        fs::write(tree.join("curated/unlisted.html"), b"unexpected").unwrap();
        assert!(build_library(&tree, &mut packages, true, false).is_err());
    }

    #[test]
    fn rejects_paths_types_and_metadata_that_cannot_be_published() {
        let inspect = |tar| {
            archive_entries(
                compressed(tar).as_slice(),
                &mut Limits::default(),
                |_, _, _, _| Ok(()),
            )
        };
        for path in ["../outside", "/absolute", "nested/../outside"] {
            assert!(inspect(tar_member(path, tar::EntryType::Regular, 0o644, b"")).is_err());
        }
        for kind in [
            tar::EntryType::Link,
            tar::EntryType::Symlink,
            tar::EntryType::Fifo,
        ] {
            assert!(inspect(tar_member("entry", kind, 0o644, b"")).is_err());
        }
        let deep = vec!["d"; MAX_PATH_DEPTH + 1].join("/");
        assert!(inspect(tar_member(&deep, tar::EntryType::Regular, 0o644, b"")).is_err());
        assert!(inspect(tar_member("entry", tar::EntryType::Regular, 0o4755, b"")).is_err());
        let duplicated = [
            tar_member("./entry", tar::EntryType::Regular, 0o644, b""),
            tar_member("entry", tar::EntryType::Regular, 0o644, b""),
        ]
        .concat();
        assert!(inspect(duplicated).is_err());
    }

    #[test]
    fn applies_entry_and_byte_limits_across_archives() {
        let tar = compressed(tar_member("entry", tar::EntryType::Regular, 0o644, b"ab"));
        let mut limits = Limits {
            bytes: MAX_EXPANDED_BYTES - 1,
            headers: 0,
        };
        assert!(archive_entries(tar.as_slice(), &mut limits, |_, _, _, _| Ok(())).is_err());
        let mut limits = Limits {
            bytes: 0,
            headers: MAX_TREE_ENTRIES,
        };
        assert!(archive_entries(tar.as_slice(), &mut limits, |_, _, _, _| Ok(())).is_err());
    }
}

//! What contestants see on the machine: its name, the wallpaper, the Firefox bookmarks and the
//! welcome text.
//!
//! Like the rest of the agent's work, every step starts from what the admin chose and overwrites
//! its own files, so running it again at the next boot gives the same result.

use std::fs;
use std::io::ErrorKind;

use ck_protocol::{
    CONFIG_FILE, CONFIG_MOUNT_POINT, Platform, Settings, StickConfig, render_computer_name,
};
use serde_json::{Value, json};

use crate::apply::{copy_path, image_copy_path, keep_image_copy, restore_image_copy, write};
use crate::error::Error;
use crate::load::Loaded;
use crate::root::{Root, remove};

const HOSTNAME: &str = "/etc/hostname";
const HOSTS: &str = "/etc/hosts";
/// What the contestant typed at first boot: the mode, a line break, the name (the uplink's desk writes it).
const TYPED_NAME: &str = "/var/lib/ck/messages/identity";
/// `ck-wallpaper`, which the Keeper image runs at login, shows this file when it exists and the
/// image's default wallpaper otherwise.
const TEAM_WALLPAPER: &str = "/etc/ck/team-wallpaper.png";
const FIREFOX_POLICIES: &str = "/usr/lib/firefox/distribution/policies.json";
/// The debian image's Chromium reads every `*.json` in this folder; its absence means a Firefox image.
pub(crate) const CHROMIUM_POLICY_DIR: &str = "/etc/chromium/policies/managed";
const CHROMIUM_BRANDING: &str = "/etc/chromium/policies/managed/20-ck-branding.json";
const HOME: &str = "/home/contestant";
/// Chromium's profile file of the bookmarks, in the template for the next account and in the contestant's home.
const SKEL_BOOKMARKS: &str = "/etc/skel/.config/chromium/Default/Bookmarks";
const HOME_BOOKMARKS: &str = "/home/contestant/.config/chromium/Default/Bookmarks";
const CHROMIUM_FALLBACK: &str = "/etc/chromium/policies/managed/30-ck-fallback.json";
/// `ck-welcome`, which the image starts with the desktop, shows these two files when the text exists.
const WELCOME_TEXT: &str = "/etc/ck/welcome.txt";
const WELCOME_TITLE: &str = "/etc/ck/welcome-title";
/// A welcome text is a few lines; a bigger one is not what the admin meant to show in a window.
const MAX_WELCOME_BYTES: usize = 16 * 1024;
/// A wallpaper is a picture; anything bigger than this is not one the admin meant to use.
const MAX_WALLPAPER_BYTES: u64 = 16 * 1024 * 1024;

/// Fails when a file cannot be written, or the Firefox policies file is not valid JSON.
pub fn apply_branding(root: &Root, loaded: &Loaded) -> Result<(), Error> {
    let config = &loaded.config;
    apply_computer_name(root, config)?;
    apply_wallpaper(root, loaded)?;
    apply_firefox(root, config)?;
    apply_chromium(root, config)?;
    apply_welcome(root, config)
}

/// The admin's pattern when there is one; with none, the name typed at first boot, else the team and number.
#[must_use]
pub fn computer_name(root: &Root, config: &StickConfig) -> String {
    if config.settings.branding.computer_name_pattern.is_empty() {
        let typed = fs::read_to_string(root.path(TYPED_NAME)).unwrap_or_default();
        let name = render_computer_name("{team}", typed.lines().nth(1).unwrap_or_default(), "", 1);
        if !name.is_empty() {
            return name;
        }
    }
    config.computer_name()
}

/// Writes the name to `/etc/hostname` and `/etc/hosts`, and on the real machine tells the running system too.
///
/// # Errors
/// When a file cannot be written.
pub fn rename_machine(root: &Root, config: &StickConfig) -> Result<(), Error> {
    apply_computer_name(root, config)?;
    if root.is_real_root() {
        set_running_hostname(&computer_name(root, config));
    }
    Ok(())
}

/// `/etc/hostname` is only read when the machine starts, so the running machine is told its new name as well.
pub fn set_running_hostname(name: &str) {
    match std::process::Command::new("hostname").arg(name).status() {
        Ok(status) if status.success() => tracing::info!("computer name set to {name}"),
        Ok(status) => tracing::warn!("could not set the computer name ({status})"),
        Err(error) => tracing::warn!("could not set the computer name: {error}"),
    }
}

fn apply_computer_name(root: &Root, config: &StickConfig) -> Result<(), Error> {
    let name = computer_name(root, config);
    write(root, HOSTNAME, format!("{name}\n").as_bytes(), 0o644)?;

    // The machine must resolve its own name, or sudo and many programs wait for a DNS timeout.
    let hosts = match fs::read_to_string(root.path(HOSTS)) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => "127.0.0.1 localhost\n".to_owned(),
        Err(e) => return Err(Error::io(format!("reading {HOSTS}"), e)),
    };
    write(
        root,
        HOSTS,
        hosts_with_name(&hosts, &name).as_bytes(),
        0o644,
    )
}

/// `hosts` with the `127.0.1.1` line set to `name`; the line is added when there is none.
fn hosts_with_name(hosts: &str, name: &str) -> String {
    let line = format!("127.0.1.1 {name}");
    let mut result = String::new();
    let mut replaced = false;
    for existing in hosts.lines() {
        if existing.split_whitespace().next() == Some("127.0.1.1") {
            if !replaced {
                result.push_str(&line);
                result.push('\n');
                replaced = true;
            }
        } else {
            result.push_str(existing);
            result.push('\n');
        }
    }
    if !replaced {
        result.push_str(&line);
        result.push('\n');
    }
    result
}

fn apply_wallpaper(root: &Root, loaded: &Loaded) -> Result<(), Error> {
    let config = &loaded.config;
    let Some(name) = &config.settings.branding.wallpaper else {
        // No wallpaper chosen: take away one from an earlier boot, so the image's own shows again.
        return remove(root, TEAM_WALLPAPER);
    };

    // The settings file holds the stick's secret and the wallpaper is readable by everyone, so it
    // is never copied out under that name. FAT ignores case.
    if name.eq_ignore_ascii_case(CONFIG_FILE) {
        tracing::warn!("the wallpaper cannot be the settings file; keeping the current wallpaper");
        return Ok(());
    }
    // The settings check makes `name` a plain file name, so it cannot point outside the folder.
    let source = root.path(&format!("{CONFIG_MOUNT_POINT}/{name}"));
    let size = match fs::metadata(&source) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => {
            tracing::warn!("the wallpaper {name} is not a file; keeping the current wallpaper");
            return Ok(());
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            tracing::warn!(
                "the wallpaper {name} is not on the stick; keeping the current wallpaper"
            );
            return Ok(());
        }
        Err(e) => return Err(Error::io(format!("reading the wallpaper {name}"), e)),
    };
    if size > MAX_WALLPAPER_BYTES {
        tracing::warn!("the wallpaper {name} is larger than {MAX_WALLPAPER_BYTES} bytes; not used");
        return Ok(());
    }
    let picture =
        fs::read(&source).map_err(|e| Error::io(format!("reading the wallpaper {name}"), e))?;
    // The name check above misses aliases of the settings file (FAT short names such as
    // `CONFIG~1.JSO`), so what is copied must also look like a picture: the settings file is text.
    if !looks_like_picture(&picture) {
        tracing::warn!("the wallpaper {name} is not a picture; keeping the current wallpaper");
        return Ok(());
    }
    write(root, TEAM_WALLPAPER, &picture, 0o644)
}

/// The first bytes of the picture formats a desktop shows as a wallpaper.
fn looks_like_picture(bytes: &[u8]) -> bool {
    const MAGIC: [&[u8]; 6] = [
        b"\x89PNG\r\n\x1a\n",
        b"\xFF\xD8\xFF",
        b"GIF87a",
        b"GIF89a",
        b"BM",
        b"RIFF",
    ];
    MAGIC.iter().any(|magic| bytes.starts_with(magic))
}

/// Applies the temporary policy on top of the current branding and restores it byte for byte.
pub fn set_fallback_https(root: &Root, enabled: bool) -> Result<(), Error> {
    let backup = format!("{FIREFOX_POLICIES}.ck-fallback");
    if !enabled {
        remove(root, CHROMIUM_FALLBACK)?;
        return match fs::rename(root.path(&backup), root.path(FIREFOX_POLICIES)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::io("restoring Firefox policies", error)),
        };
    }

    let chromium = has_chromium(root);
    if chromium {
        write(
            root,
            CHROMIUM_FALLBACK,
            b"{ \"HttpsOnlyMode\": \"force_enabled\" }\n",
            0o644,
        )?;
    }
    let original = match fs::read(root.path(FIREFOX_POLICIES)) {
        Ok(original) => original,
        // A Chromium-only image has no Firefox policies.
        Err(error) if chromium && error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io("reading Firefox policies", error)),
    };
    let mut document: Value = serde_json::from_slice(&original)
        .map_err(|error| Error::PoliciesUnreadable(error.to_string()))?;
    let policies = document["policies"]
        .as_object_mut()
        .ok_or_else(|| Error::PoliciesUnreadable("there is no \"policies\" object".to_owned()))?;
    policies.insert("HttpsOnlyMode".to_owned(), json!("force_enabled"));
    let updated = serde_json::to_vec_pretty(&document)
        .map_err(|error| Error::PoliciesUnreadable(error.to_string()))?;
    write(root, &backup, &original, 0o644)?;
    write(root, FIREFOX_POLICIES, &updated, 0o644)
}

fn has_chromium(root: &Root) -> bool {
    root.path(CHROMIUM_POLICY_DIR).is_dir()
}

/// The Chromium twin of `apply_firefox`: the home page goes in the image's `20-ck-branding.json`, and the
/// bookmarks go in the contestant's profile (`write_chromium_bookmarks`). Does nothing on an image without Chromium.
fn apply_chromium(root: &Root, config: &StickConfig) -> Result<(), Error> {
    if !has_chromium(root) {
        return Ok(());
    }
    move_legacy_copies(root)?;
    // The two do not depend on each other: a failed profile write must not leave the home page unset.
    let bookmarks = write_chromium_bookmarks(root, &config.settings);
    let policy = apply_chromium_policy(root, config);
    bookmarks.and(policy)
}

fn apply_chromium_policy(root: &Root, config: &StickConfig) -> Result<(), Error> {
    let branding = &config.settings.branding;
    let Some(url) = &branding.home_page else {
        return restore_image_copy(root, CHROMIUM_BRANDING);
    };
    let image_copy = image_copy_path(CHROMIUM_BRANDING);
    let source = if root
        .path(&image_copy)
        .try_exists()
        .map_err(|e| Error::io(format!("checking {image_copy}"), e))?
    {
        image_copy.as_str()
    } else {
        CHROMIUM_BRANDING
    };
    let text = fs::read_to_string(root.path(source))
        .map_err(|e| Error::io(format!("reading {source}"), e))?;
    let mut document: Value =
        serde_json::from_str(&text).map_err(|e| Error::PoliciesUnreadable(e.to_string()))?;
    let policies = document
        .as_object_mut()
        .ok_or_else(|| Error::PoliciesUnreadable("the policies are not an object".to_owned()))?;
    keep_image_copy(root, CHROMIUM_BRANDING)?;
    policies.insert("HomepageLocation".to_owned(), json!(url));
    policies.insert("RestoreOnStartup".to_owned(), json!(4));
    policies.insert("RestoreOnStartupURLs".to_owned(), json!([url]));
    let mut output = serde_json::to_string_pretty(&document)
        .map_err(|e| Error::PoliciesUnreadable(e.to_string()))?;
    output.push('\n');
    write(root, CHROMIUM_BRANDING, output.as_bytes(), 0o644)
}

/// Chromium shows policy bookmarks only inside a folder, so the bookmarks are put in the profile's own
/// `Bookmarks` file instead, as entries of the bar itself. The file is written only here, at boot before
/// the desktop starts: Chromium overwrites it when it exits, so a change made while it runs shows after
/// the next start. `EditBookmarksEnabled: false` in the image policy keeps the contestant from changing them.
/// It goes to `/etc/skel` (the next account after a reset) and to the contestant's home when that exists.
fn write_chromium_bookmarks(root: &Root, settings: &Settings) -> Result<(), Error> {
    let bytes = chromium_bookmarks_file(settings);
    write_profile_file(root, SKEL_BOOKMARKS, &bytes, None)?;
    let home_exists = fs::symlink_metadata(root.path(HOME)).is_ok_and(|meta| meta.is_dir());
    if let (true, Some((uid, gid))) = (home_exists, contestant_ids(root)) {
        write_profile_file(root, HOME_BOOKMARKS, &bytes, Some((uid, gid)))?;
    }
    Ok(())
}

/// The `Bookmarks` file: the contest page first, then the admin's bookmarks without a copy of the contest
/// page, then Documentation, all straight on the bookmarks bar. No checksum: Chromium accepts the file
/// without one and writes its own at the next exit.
fn chromium_bookmarks_file(settings: &Settings) -> Vec<u8> {
    let contest = contest_bookmark(settings);
    let mut entries: Vec<(String, String)> = Vec::new();
    if let Some((title, url)) = &contest {
        entries.push(((*title).to_owned(), url.clone()));
    }
    for b in &settings.branding.bookmarks {
        // The settings check already limits the admin's bookmarks to http and https addresses.
        if contest.as_ref().is_none_or(|(_, url)| *url != b.url) {
            entries.push((b.title.clone(), b.url.clone()));
        }
    }
    entries.push((
        "Documentation".to_owned(),
        crate::docs::INDEX_URL.to_owned(),
    ));
    let children: Vec<Value> = entries
        .iter()
        .enumerate()
        .map(|(i, (name, url))| {
            json!({ "id": (i + 4).to_string(), "type": "url", "name": name, "url": url })
        })
        .collect();
    let folder = |id: &str, name: &str, children: Vec<Value>| json!({ "id": id, "type": "folder", "name": name, "children": children });
    let document = json!({
        "roots": {
            "bookmark_bar": folder("1", "Bookmarks bar", children),
            "other": folder("2", "Other bookmarks", Vec::new()),
            "synced": folder("3", "Mobile bookmarks", Vec::new()),
        },
        "version": 1,
    });
    let mut bytes = serde_json::to_vec_pretty(&document).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

fn contestant_ids(root: &Root) -> Option<(u32, u32)> {
    let passwd = fs::read_to_string(root.path("/etc/passwd")).ok()?;
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some("contestant"))?;
    let mut fields = line.split(':').skip(2);
    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
}

/// Writes `absolute` atomically. The folders on the way are made when missing and never followed when
/// they are links, so a contestant cannot point this root-run write elsewhere. With `owner` the folders
/// and the file belong to the contestant, as Chromium would have made them.
fn write_profile_file(
    root: &Root,
    absolute: &str,
    bytes: &[u8],
    owner: Option<(u32, u32)>,
) -> Result<(), Error> {
    let owner = owner.filter(|_| root.is_real_root());
    let mut folder = String::new();
    let parts: Vec<&str> = absolute.trim_start_matches('/').split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        folder.push('/');
        folder.push_str(part);
        if i + 1 == parts.len() {
            break;
        }
        let path = root.path(&folder);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => continue,
            Ok(_) => {
                tracing::warn!("{folder} is not a folder; the Chromium bookmarks are not placed");
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(format!("checking {folder}"), e)),
        }
        fs::create_dir(&path).map_err(|e| Error::io(format!("making {folder}"), e))?;
        give_away(&path, owner).map_err(|e| Error::io(format!("giving {folder} away"), e))?;
    }
    // Replaces the file by rename, so a link at that name is replaced and never followed.
    write(root, absolute, bytes, 0o644)?;
    give_away(&root.path(absolute), owner)
        .map_err(|e| Error::io(format!("giving {absolute} away"), e))
}

#[cfg(unix)]
fn give_away(path: &std::path::Path, owner: Option<(u32, u32)>) -> std::io::Result<()> {
    match owner {
        Some((uid, gid)) => std::os::unix::fs::lchown(path, Some(uid), Some(gid)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn give_away(_: &std::path::Path, _: Option<(u32, u32)>) -> std::io::Result<()> {
    Ok(())
}

/// The contest's own page as (title, address), the way Forge links it, so a stick
/// always gets it even when the admin removed it from the bookmarks. `None` for a judge with no
/// contest page, an id that is not a number, or a site the stick does not allow.
fn contest_bookmark(settings: &Settings) -> Option<(&'static str, String)> {
    let contest = &settings.contest;
    let id = contest.contest_id.trim();
    // Digits only: the id goes into a URL, so nothing else can change its path or host.
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (title, host) = match contest.platform {
        Platform::Codeforces => ("Codeforces", "codeforces.com"),
        Platform::Vjudge => ("VJudge", "vjudge.net"),
        Platform::Kilonova | Platform::Other => return None,
    };
    // The bookmark must not open a site the admin did not allow; the allowlist is never widened here.
    let allowed = settings.network.allowed_domains.iter().any(|site| {
        let site = site.trim_start_matches('.');
        host == site || host.ends_with(&format!(".{site}"))
    });
    if !allowed {
        tracing::warn!("the contest site {host} is not an allowed site; no contest bookmark");
        return None;
    }
    Some((title, format!("https://{host}/contest/{id}")))
}

/// Older agents kept the image's copy next to the branding file, where Chromium reads it as a policy file. On an
/// image whose root is not reset at boot it is still there: move it to its place, or drop it when that has one.
fn move_legacy_copies(root: &Root) -> Result<(), Error> {
    for suffix in [".ck-image", ".ck-image-absent"] {
        let old = root.path(&format!("{CHROMIUM_BRANDING}{suffix}"));
        if !old
            .try_exists()
            .map_err(|e| Error::io("checking an old policy copy", e))?
        {
            continue;
        }
        let new = root.path(&copy_path(CHROMIUM_BRANDING, suffix));
        if new.exists() {
            remove(root, &format!("{CHROMIUM_BRANDING}{suffix}"))?;
            continue;
        }
        if let Some(folder) = new.parent() {
            fs::create_dir_all(folder)
                .map_err(|e| Error::io("making the folder of the policy copy", e))?;
        }
        fs::rename(&old, &new).map_err(|e| Error::io("moving an old policy copy", e))?;
    }
    Ok(())
}

/// Sets the bookmarks and the home page. Everything else in the image's policies, such as the proxy
/// certificate, stays as it is. Settings the admin left empty keep the image's own.
fn apply_firefox(root: &Root, config: &StickConfig) -> Result<(), Error> {
    let branding = &config.settings.branding;
    if branding.bookmarks.is_empty() && branding.home_page.is_none() {
        // Bookmarks or a home page from an earlier boot go away with the settings.
        return restore_image_copy(root, FIREFOX_POLICIES);
    }
    // Always built from the image's own policies, so a bookmark list or home page that was taken out of
    // the settings does not stay from an earlier boot.
    let image_copy = format!("{FIREFOX_POLICIES}.ck-image");
    let source = if root
        .path(&image_copy)
        .try_exists()
        .map_err(|e| Error::io(format!("checking {image_copy}"), e))?
    {
        image_copy.as_str()
    } else {
        FIREFOX_POLICIES
    };
    let text = match fs::read_to_string(root.path(source)) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            tracing::warn!(
                "this image has no Firefox policies file; bookmarks and home page not set"
            );
            return Ok(());
        }
        Err(e) => return Err(Error::io(format!("reading {source}"), e)),
    };
    let mut document: Value =
        serde_json::from_str(&text).map_err(|e| Error::PoliciesUnreadable(e.to_string()))?;
    let policies = document
        .get_mut("policies")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::PoliciesUnreadable("there is no \"policies\" object".to_owned()))?;
    // Only a file that reads as policies becomes the baseline: a damaged one must not be kept as the image's.
    keep_image_copy(root, FIREFOX_POLICIES)?;

    if !branding.bookmarks.is_empty() {
        let mut bookmarks: Vec<Value> = branding
            .bookmarks
            .iter()
            .map(|b| json!({ "Placement": "toolbar", "Title": b.title, "URL": b.url }))
            .collect();
        if let Some(bookmark) = policies
            .get("Bookmarks")
            .and_then(Value::as_array)
            .and_then(|list| {
                list.iter()
                    .find(|bookmark| bookmark["URL"] == crate::docs::INDEX_URL)
            })
        {
            bookmarks.push(bookmark.clone());
        }
        policies.insert("Bookmarks".to_owned(), Value::Array(bookmarks));
    }
    if let Some(url) = &branding.home_page {
        let home = policies
            .entry("Homepage")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| Error::PoliciesUnreadable("\"Homepage\" is not an object".to_owned()))?;
        home.insert("URL".to_owned(), json!(url));
        home.insert("StartPage".to_owned(), json!("homepage"));
        home.insert("Locked".to_owned(), json!(true));
    }

    let mut output = serde_json::to_string_pretty(&document)
        .map_err(|e| Error::PoliciesUnreadable(e.to_string()))?;
    output.push('\n');
    write(root, FIREFOX_POLICIES, output.as_bytes(), 0o644)
}

/// Writes the welcome text and its title, or takes them away when the admin chose no text, so a
/// text from an earlier boot does not stay.
fn apply_welcome(root: &Root, config: &StickConfig) -> Result<(), Error> {
    let branding = &config.settings.branding;
    let text = branding.welcome_text.trim();
    if text.len() > MAX_WELCOME_BYTES {
        tracing::warn!("the welcome text is longer than {MAX_WELCOME_BYTES} bytes; not shown");
    }
    if text.is_empty() || text.len() > MAX_WELCOME_BYTES {
        remove(root, WELCOME_TEXT)?;
        return remove(root, WELCOME_TITLE);
    }
    // The title is one line: the first line of the display name, or a plain "Welcome".
    let title = branding.display_name.lines().next().unwrap_or("").trim();
    let title = if title.is_empty() { "Welcome" } else { title };
    write(root, WELCOME_TEXT, format!("{text}\n").as_bytes(), 0o644)?;
    write(root, WELCOME_TITLE, format!("{title}\n").as_bytes(), 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_name_in_the_hosts_file_and_keeps_the_rest() {
        let hosts = "127.0.0.1 localhost\n127.0.1.1 ubuntu\n\n::1 ip6-localhost\n";
        assert_eq!(
            hosts_with_name(hosts, "team-a-3"),
            "127.0.0.1 localhost\n127.0.1.1 team-a-3\n\n::1 ip6-localhost\n"
        );
    }

    #[test]
    fn adds_the_line_when_the_hosts_file_has_none_and_never_twice() {
        assert_eq!(
            hosts_with_name("127.0.0.1 localhost\n", "x"),
            "127.0.0.1 localhost\n127.0.1.1 x\n"
        );
        assert_eq!(
            hosts_with_name("127.0.1.1 a\n127.0.1.1 b\n", "x"),
            "127.0.1.1 x\n"
        );
    }

    #[test]
    fn the_fallback_policy_is_written_for_chromium_and_removed_with_a_missing_firefox_file() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let root = Root::new(dir.path());
        // Neither browser: still an error, as before.
        assert!(set_fallback_https(&root, true).is_err());

        let managed = dir.path().join("etc/chromium/policies/managed");
        fs::create_dir_all(&managed).expect("folder");
        set_fallback_https(&root, true).expect("chromium only");
        let text = fs::read_to_string(managed.join("30-ck-fallback.json")).expect("policy");
        assert_eq!(
            serde_json::from_str::<Value>(&text).expect("json")["HttpsOnlyMode"],
            "force_enabled"
        );
        set_fallback_https(&root, false).expect("close");
        assert!(!managed.join("30-ck-fallback.json").exists());
    }
}

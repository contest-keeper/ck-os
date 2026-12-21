use std::fs;

use ck_agent_config::{Error, Root, apply_basics, apply_branding, load};
use serde_json::Value;
use tempfile::TempDir;

/// The image's own policies, shortened but with the parts that must survive.
const IMAGE_POLICIES: &str = r#"{
  "policies": {
    "Bookmarks": [{"Placement": "toolbar", "Title": "Judge", "URL": "https://image.example/"}],
    "Certificates": {"ImportEnterpriseRoots": true, "Install": ["/etc/squid/squidCA.crt"]},
    "DisableTelemetry": true,
    "Homepage": {"Locked": true, "StartPage": "homepage", "URL": "file:///htmlfile/documentHtml/index.html"}
  }
}"#;

const IMAGE_HOSTS: &str =
    "127.0.0.1 localhost\n127.0.1.1 ubuntu\n\n::1 ip6-localhost ip6-loopback\n";

fn settings(branding: &str) -> String {
    format!(
        r#"{{
    "schema": 1,
    "stick_id": "03c9f556",
    "created_at": "2026-11-10T15:22",
    "token": "the-secret",
    "machine_number": 7,
    "team": "Team A",
    "site": "Lab 1",
    "branding": {branding}
}}"#
    )
}

fn stick(settings: &str) -> (TempDir, Root) {
    let dir = TempDir::new().expect("temp dir");
    let root = Root::new(dir.path());
    for (path, content) in [
        ("ck-config/config.json", settings),
        ("etc/hostname", "ubuntu\n"),
        ("etc/hosts", IMAGE_HOSTS),
        ("usr/lib/firefox/distribution/policies.json", IMAGE_POLICIES),
    ] {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        fs::write(file, content).expect(path);
    }
    (dir, root)
}

fn apply(root: &Root) -> Result<(), Error> {
    let loaded = load(root).expect("valid settings");
    apply_basics(root, &loaded)?;
    apply_branding(root, &loaded)
}

fn read(dir: &TempDir, path: &str) -> String {
    fs::read_to_string(dir.path().join(path)).expect(path)
}

fn policies(dir: &TempDir) -> Value {
    serde_json::from_str(&read(dir, "usr/lib/firefox/distribution/policies.json")).expect("json")
}

#[test]
fn names_the_computer_from_the_pattern_team_site_and_number() {
    let (dir, root) = stick(&settings(
        r#"{"computer_name_pattern": "{site}-{team}-{n}"}"#,
    ));
    apply(&root).expect("apply");

    assert_eq!(read(&dir, "etc/hostname"), "lab-1-team-a-7\n");
    assert_eq!(
        read(&dir, "etc/hosts"),
        "127.0.0.1 localhost\n127.0.1.1 lab-1-team-a-7\n\n::1 ip6-localhost ip6-loopback\n"
    );
}

#[test]
fn without_a_pattern_the_name_typed_at_first_boot_names_the_computer() {
    let (dir, root) = stick(&settings(r#"{"computer_name_pattern": ""}"#));
    apply(&root).expect("apply");
    assert_eq!(
        read(&dir, "etc/hostname"),
        "team-a-7\n",
        "nothing typed yet"
    );

    fs::create_dir_all(dir.path().join("var/lib/ck/messages")).expect("folder");
    fs::write(
        dir.path().join("var/lib/ck/messages/identity"),
        "team\nThe Bit Wizards",
    )
    .expect("typed");
    apply(&root).expect("apply");
    assert_eq!(read(&dir, "etc/hostname"), "the-bit-wizards\n");

    // The admin's pattern wins over what was typed.
    let (dir, root) = stick(&settings(r#"{"computer_name_pattern": "{team}-{n}"}"#));
    fs::create_dir_all(dir.path().join("var/lib/ck/messages")).expect("folder");
    fs::write(
        dir.path().join("var/lib/ck/messages/identity"),
        "team\nThe Bit Wizards",
    )
    .expect("typed");
    apply(&root).expect("apply");
    assert_eq!(read(&dir, "etc/hostname"), "team-a-7\n");
}

#[test]
fn a_stick_without_a_number_counts_as_machine_1() {
    let text = settings("{}").replace("\"machine_number\": 7,", "");
    let (dir, root) = stick(&text);
    apply(&root).expect("apply");
    assert_eq!(read(&dir, "etc/hostname"), "team-a-1\n");
}

#[test]
fn copies_the_wallpaper_from_the_stick_and_takes_it_away_when_none_is_chosen() {
    let (dir, root) = stick(&settings(r#"{"wallpaper": "wall.png"}"#));
    fs::write(
        dir.path().join("ck-config/wall.png"),
        b"\x89PNG\r\n\x1a\npicture",
    )
    .expect("wallpaper");
    apply(&root).expect("apply");
    assert_eq!(
        fs::read(dir.path().join("etc/ck/team-wallpaper.png")).expect("copied"),
        b"\x89PNG\r\n\x1a\npicture"
    );

    // The same stick is configured again with no wallpaper: the image's own shows again.
    fs::write(dir.path().join("ck-config/config.json"), settings("{}")).expect("new settings");
    apply(&root).expect("apply again");
    assert!(!dir.path().join("etc/ck/team-wallpaper.png").exists());
}

#[test]
fn the_settings_file_is_never_copied_out_as_the_wallpaper() {
    // The settings file holds the stick's secret and the wallpaper is readable by everyone.
    let (dir, root) = stick(&settings(r#"{"wallpaper": "config.json"}"#));
    apply(&root).expect("apply");
    assert!(!dir.path().join("etc/ck/team-wallpaper.png").exists());
    assert_eq!(read(&dir, "etc/hostname"), "team-a-7\n");
}

#[test]
fn an_alias_of_the_settings_file_is_not_a_picture() {
    // FAT short names reach the settings file under another name.
    let (dir, root) = stick(&settings(r#"{"wallpaper": "CONFIG~1.JSO"}"#));
    let json = fs::read(dir.path().join("ck-config/config.json")).expect("settings");
    fs::write(dir.path().join("ck-config/CONFIG~1.JSO"), json).expect("alias");
    apply(&root).expect("apply");
    assert!(!dir.path().join("etc/ck/team-wallpaper.png").exists());
}

#[test]
fn a_missing_wallpaper_file_does_not_stop_the_other_settings() {
    let (dir, root) = stick(&settings(r#"{"wallpaper": "gone.png"}"#));
    fs::create_dir_all(dir.path().join("etc/ck")).expect("folder");
    fs::write(dir.path().join("etc/ck/team-wallpaper.png"), b"earlier").expect("earlier");
    apply(&root).expect("apply");
    assert_eq!(read(&dir, "etc/hostname"), "team-a-7\n");
    assert_eq!(read(&dir, "etc/ck/team-wallpaper.png"), "earlier");
}

#[test]
fn sets_bookmarks_and_home_page_and_keeps_the_rest_of_the_firefox_policies() {
    let branding = r#"{
        "bookmarks": [{"title": "Judge", "url": "https://judge.example/c/1"},
                      {"title": "Docs", "url": "https://docs.example/"}],
        "home_page": "https://judge.example/"
    }"#;
    let (dir, root) = stick(&settings(branding));
    apply(&root).expect("apply");

    let json = policies(&dir);
    let policies = &json["policies"];
    let titles: Vec<&str> = policies["Bookmarks"]
        .as_array()
        .expect("bookmarks")
        .iter()
        .map(|b| b["Title"].as_str().expect("title"))
        .collect();
    assert_eq!(titles, ["Judge", "Docs"]);
    assert_eq!(policies["Bookmarks"][0]["URL"], "https://judge.example/c/1");
    assert_eq!(policies["Bookmarks"][0]["Placement"], "toolbar");
    assert_eq!(policies["Homepage"]["URL"], "https://judge.example/");
    assert_eq!(policies["Homepage"]["Locked"], true);
    // What the admin did not touch, such as the proxy certificate, is still there.
    assert_eq!(
        policies["Certificates"]["Install"][0],
        "/etc/squid/squidCA.crt"
    );
    assert_eq!(policies["DisableTelemetry"], true);
}

#[test]
fn an_offline_docs_bookmark_is_accepted_and_reaches_the_browser_policies() {
    // The browsers' own allowlists already let /opt/ck-docs/ through; the settings must not be
    // refused for pointing there, and a path outside it still is.
    let docs = r#"{"bookmarks": [{"title": "C++ (offline)", "url": "file:///opt/ck-docs/cppreference/index.html"}]}"#;
    let (dir, root) = stick(&settings(docs));
    apply(&root).expect("apply");
    assert_eq!(
        policies(&dir)["policies"]["Bookmarks"][0]["URL"],
        "file:///opt/ck-docs/cppreference/index.html"
    );
    for bad in ["file:///etc/passwd", "file:///opt/ck-docs/../etc/passwd"] {
        let branding = format!(r#"{{"bookmarks": [{{"title": "x", "url": "{bad}"}}]}}"#);
        let (_dir, root) = stick(&settings(&branding));
        assert!(load(&root).is_err(), "{bad}");
    }
}

#[test]
fn empty_bookmarks_and_no_home_page_leave_the_image_policies_untouched() {
    let (dir, root) = stick(&settings("{}"));
    apply(&root).expect("apply");
    assert_eq!(
        read(&dir, "usr/lib/firefox/distribution/policies.json"),
        IMAGE_POLICIES
    );
}

#[test]
fn applying_twice_gives_the_same_result() {
    let branding = r#"{"bookmarks": [{"title": "Judge", "url": "https://judge.example/"}],
                       "home_page": "https://judge.example/"}"#;
    let (dir, root) = stick(&settings(branding));
    apply(&root).expect("first");
    let first = (
        read(&dir, "etc/hosts"),
        read(&dir, "usr/lib/firefox/distribution/policies.json"),
    );
    apply(&root).expect("second");
    assert_eq!(
        first,
        (
            read(&dir, "etc/hosts"),
            read(&dir, "usr/lib/firefox/distribution/policies.json")
        )
    );
}

#[test]
fn a_broken_policies_file_is_reported_and_left_as_it_is() {
    let branding = r#"{"home_page": "https://judge.example/"}"#;
    let (dir, root) = stick(&settings(branding));
    let file = dir
        .path()
        .join("usr/lib/firefox/distribution/policies.json");
    fs::write(&file, "{ not json").expect("broken");
    assert!(matches!(apply(&root), Err(Error::PoliciesUnreadable(_))));
    assert_eq!(fs::read_to_string(file).expect("read"), "{ not json");
}

#[test]
fn writes_the_welcome_text_and_title_and_takes_them_away_when_none_is_chosen() {
    let branding = r#"{"display_name": "Spring Contest 2026\nsecond line", "welcome_text": "  Good luck!\nNo outside help.  "}"#;
    let (dir, root) = stick(&settings(branding));
    apply(&root).expect("apply");
    assert_eq!(
        read(&dir, "etc/ck/welcome.txt"),
        "Good luck!\nNo outside help.\n"
    );
    assert_eq!(read(&dir, "etc/ck/welcome-title"), "Spring Contest 2026\n");

    // The same stick is configured again with no text: the window must not show the old one.
    fs::write(dir.path().join("ck-config/config.json"), settings("{}")).expect("new settings");
    apply(&root).expect("apply again");
    assert!(!dir.path().join("etc/ck/welcome.txt").exists());
    assert!(!dir.path().join("etc/ck/welcome-title").exists());
}

#[test]
fn the_title_is_welcome_without_a_display_name_and_a_huge_text_is_not_used() {
    let (dir, root) = stick(&settings(r#"{"welcome_text": "Hello"}"#));
    apply(&root).expect("apply");
    assert_eq!(read(&dir, "etc/ck/welcome-title"), "Welcome\n");

    let huge = "x".repeat(20_000);
    let (dir, root) = stick(&settings(&format!(r#"{{"welcome_text": "{huge}"}}"#)));
    apply(&root).expect("apply");
    assert!(!dir.path().join("etc/ck/welcome.txt").exists());
    assert_eq!(
        read(&dir, "etc/hostname"),
        "team-a-7\n",
        "the rest is still applied"
    );
}

#[test]
fn bookmarks_and_home_page_taken_out_of_the_settings_go_back_to_the_images() {
    let chosen = r#"{
        "bookmarks": [{"title": "Docs", "url": "https://docs.example/"}],
        "home_page": "https://judge.example/"
    }"#;
    let (dir, root) = stick(&settings(chosen));
    apply(&root).expect("apply with bookmarks");
    assert_eq!(
        policies(&dir)["policies"]["Homepage"]["URL"],
        "https://judge.example/"
    );

    // Only the home page is taken away: the image's bookmarks come back, the new home page stays.
    let only_home = r#"{"home_page": "https://other.example/"}"#;
    fs::write(
        dir.path().join("ck-config/config.json"),
        settings(only_home),
    )
    .expect("settings");
    apply(&root).expect("apply with a home page only");
    let json = policies(&dir);
    assert_eq!(json["policies"]["Bookmarks"][0]["Title"], "Judge");
    assert_eq!(
        json["policies"]["Homepage"]["URL"],
        "https://other.example/"
    );

    // Nothing chosen any more: the image's own policies are back.
    fs::write(dir.path().join("ck-config/config.json"), settings("{}")).expect("settings");
    apply(&root).expect("apply with nothing");
    assert_eq!(
        policies(&dir),
        serde_json::from_str::<Value>(IMAGE_POLICIES).expect("image")
    );
}

#[test]
fn damaged_firefox_policies_are_not_kept_as_the_images_baseline() {
    let chosen = r#"{"home_page": "https://judge.example/"}"#;
    let (dir, root) = stick(&settings(chosen));
    let live = dir
        .path()
        .join("usr/lib/firefox/distribution/policies.json");
    fs::write(&live, "{ not json").expect("damage");
    assert!(apply(&root).is_err());
    assert!(
        !dir.path()
            .join("usr/lib/firefox/distribution/policies.json.ck-image")
            .exists()
    );

    // Once the file is repaired the next boot works from it.
    fs::write(&live, IMAGE_POLICIES).expect("repair");
    apply(&root).expect("apply after the repair");
    assert_eq!(
        policies(&dir)["policies"]["Homepage"]["URL"],
        "https://judge.example/"
    );
}

const CHROMIUM_BRANDING: &str = "etc/chromium/policies/managed/20-ck-branding.json";
const IMAGE_CHROMIUM: &str = r#"{
  "EditBookmarksEnabled": false,
  "HomepageLocation": "about:blank"
}"#;
const SKEL_BOOKMARKS: &str = "etc/skel/.config/chromium/Default/Bookmarks";

/// The entries on the bookmarks bar of the profile file the agent wrote, as (name, url).
fn bar(dir: &TempDir, path: &str) -> Vec<(String, String)> {
    let json: Value = serde_json::from_str(&read(dir, path)).expect("json");
    assert!(json.get("checksum").is_none());
    json["roots"]["bookmark_bar"]["children"]
        .as_array()
        .expect("children")
        .iter()
        .map(|b| {
            // Straight on the bar: no folder between the bar and the bookmark.
            assert_eq!(b["type"], "url");
            (
                b["name"].as_str().expect("name").to_owned(),
                b["url"].as_str().expect("url").to_owned(),
            )
        })
        .collect()
}

#[test]
fn sets_chromium_bookmarks_and_home_page_and_takes_them_away_again() {
    let chosen = r#"{
        "bookmarks": [{"title": "Judge", "url": "https://judge.example/"}],
        "home_page": "https://judge.example/"
    }"#;
    let (dir, root) = stick(&settings(chosen));
    let file = dir.path().join(CHROMIUM_BRANDING);
    fs::create_dir_all(file.parent().expect("parent")).expect("folder");
    fs::write(&file, IMAGE_CHROMIUM).expect("image policies");

    apply(&root).expect("apply");
    let json: Value = serde_json::from_str(&read(&dir, CHROMIUM_BRANDING)).expect("json");
    assert!(json.get("ManagedBookmarks").is_none());
    assert_eq!(json["EditBookmarksEnabled"], false);
    assert_eq!(
        bar(&dir, SKEL_BOOKMARKS),
        [
            ("Judge".to_owned(), "https://judge.example/".to_owned()),
            (
                "Documentation".to_owned(),
                "file:///opt/ck-docs/index.html".to_owned()
            )
        ]
    );
    assert_eq!(json["HomepageLocation"], "https://judge.example/");
    assert_eq!(json["RestoreOnStartupURLs"][0], "https://judge.example/");
    only_json_files_in_the_policy_folder(&dir);

    fs::write(dir.path().join("ck-config/config.json"), settings("{}")).expect("settings");
    apply(&root).expect("apply with nothing");
    assert_eq!(read(&dir, CHROMIUM_BRANDING), IMAGE_CHROMIUM);
    only_json_files_in_the_policy_folder(&dir);
}

/// Settings for a contest on `platform` with `id`, whose judge site is allowed when `allowed` says so.
fn contest_settings(platform: &str, id: &str, allowed: &str, bookmarks: &str) -> String {
    let contest = serde_json::json!({ "name": "Round <5> \"final\"", "platform": platform, "contest_id": id });
    settings(&format!(r#"{{"bookmarks": {bookmarks}}}"#)).replacen(
        "\"team\"",
        &format!("\"contest\": {contest}, \"allowed_domains\": [\"{allowed}\"], \"team\""),
        1,
    )
}

fn chromium_bookmarks(chosen: &str) -> Vec<(String, String)> {
    let (dir, root) = stick(chosen);
    let file = dir.path().join(CHROMIUM_BRANDING);
    fs::create_dir_all(file.parent().expect("parent")).expect("folder");
    fs::write(&file, IMAGE_CHROMIUM).expect("image policies");
    apply(&root).expect("apply");
    bar(&dir, SKEL_BOOKMARKS)
}

#[test]
fn the_contest_is_always_the_first_bookmark_on_the_bar() {
    // No admin bookmarks at all: the contest still gets one.
    let list = chromium_bookmarks(&contest_settings(
        "codeforces",
        "2042",
        ".codeforces.com",
        "[]",
    ));
    assert_eq!(
        list,
        [
            (
                "Codeforces".to_owned(),
                "https://codeforces.com/contest/2042".to_owned()
            ),
            (
                "Documentation".to_owned(),
                "file:///opt/ck-docs/index.html".to_owned()
            )
        ]
    );

    // Forge's copy of the same page is not listed twice, the admin's own stay after it, and a title with
    // quotes and markup comes back unchanged.
    let forge = r#"[{"title": "Wiki \"x\" <b>", "url": "https://wiki.example/"}, {"title": "VJudge", "url": "https://vjudge.net/contest/77"}]"#;
    let list = chromium_bookmarks(&contest_settings("vjudge", "77", "vjudge.net", forge));
    assert_eq!(
        list,
        [
            (
                "VJudge".to_owned(),
                "https://vjudge.net/contest/77".to_owned()
            ),
            (
                "Wiki \"x\" <b>".to_owned(),
                "https://wiki.example/".to_owned()
            ),
            (
                "Documentation".to_owned(),
                "file:///opt/ck-docs/index.html".to_owned()
            )
        ]
    );
}

#[test]
fn no_contest_bookmark_for_a_hostile_id_another_judge_or_a_site_that_is_not_allowed() {
    for (platform, id, allowed) in [
        ("codeforces", "1/../../evil", ".codeforces.com"),
        ("codeforces", "1?x=\"<script>", ".codeforces.com"),
        ("codeforces", "", ".codeforces.com"),
        ("kilonova", "12", ".kilonova.ro"),
        ("codeforces", "2042", ".cppreference.com"),
        ("codeforces", "2042", "evilcodeforces.com"),
    ] {
        let list = chromium_bookmarks(&contest_settings(platform, id, allowed, "[]"));
        assert_eq!(list.len(), 1, "{platform} {id} {allowed}");
        assert_eq!(list[0].0, "Documentation");
    }
}

#[cfg(unix)]
#[test]
fn the_contestants_home_gets_the_file_and_a_linked_profile_folder_is_not_followed() {
    let chosen = contest_settings("codeforces", "2042", ".codeforces.com", "[]");
    let (dir, root) = stick(&chosen);
    let managed = dir.path().join(CHROMIUM_BRANDING);
    fs::create_dir_all(managed.parent().expect("parent")).expect("folder");
    fs::write(&managed, IMAGE_CHROMIUM).expect("image policies");
    fs::create_dir_all(dir.path().join("home/contestant")).expect("home");
    fs::write(
        dir.path().join("etc/passwd"),
        "contestant:x:1000:1000::/home/contestant:/bin/bash\n",
    )
    .expect("passwd");
    apply(&root).expect("apply");
    let home_file = "home/contestant/.config/chromium/Default/Bookmarks";
    assert_eq!(bar(&dir, home_file)[0].0, "Codeforces");

    // The contestant swaps the profile folder for a link elsewhere: nothing is written through it.
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("elsewhere");
    fs::remove_dir_all(dir.path().join("home/contestant/.config")).expect("remove");
    std::os::unix::fs::symlink(&elsewhere, dir.path().join("home/contestant/.config"))
        .expect("link");
    apply(&root).expect("apply again");
    assert_eq!(fs::read_dir(&elsewhere).expect("dir").count(), 0);
}

/// Chromium reads every file of its policy folder as JSON and the later name wins, so the image's copy kept as
/// `20-ck-branding.json.ck-image` overrode the bookmarks and home page on the stick.
fn only_json_files_in_the_policy_folder(dir: &TempDir) {
    let managed = dir.path().join("etc/chromium/policies/managed");
    for entry in fs::read_dir(managed).expect("folder") {
        let path = entry.expect("entry").path();
        assert!(
            path.extension().is_some_and(|ext| ext == "json"),
            "{} would be read as a policy",
            path.display()
        );
    }
}

#[test]
fn an_image_copy_left_next_to_the_policy_by_an_older_agent_is_moved_away() {
    let chosen = r#"{"bookmarks": [{"title": "Judge", "url": "https://judge.example/"}]}"#;
    let (dir, root) = stick(&settings(chosen));
    let file = dir.path().join(CHROMIUM_BRANDING);
    fs::create_dir_all(file.parent().expect("parent")).expect("folder");
    fs::write(&file, IMAGE_CHROMIUM).expect("image policies");
    fs::write(format!("{}.ck-image", file.display()), IMAGE_CHROMIUM).expect("old copy");

    apply(&root).expect("apply");
    only_json_files_in_the_policy_folder(&dir);
    assert_eq!(bar(&dir, SKEL_BOOKMARKS)[0].0, "Judge");
}

#[test]
fn fallback_https_only_is_forced_for_chromium_and_firefox_alike_and_lifted_again() {
    let (dir, root) = stick(&settings("{}"));
    let managed = dir.path().join("etc/chromium/policies/managed");
    fs::create_dir_all(&managed).expect("folder");
    let firefox = dir
        .path()
        .join("usr/lib/firefox/distribution/policies.json");
    fs::create_dir_all(firefox.parent().expect("parent")).expect("folder");
    fs::write(&firefox, r#"{"policies": {}}"#).expect("firefox");

    ck_agent_config::set_fallback_https(&root, true).expect("open");
    let chromium: Value = serde_json::from_str(
        &fs::read_to_string(managed.join("30-ck-fallback.json")).expect("file"),
    )
    .expect("json");
    assert_eq!(chromium["HttpsOnlyMode"], "force_enabled");
    assert!(
        fs::read_to_string(&firefox)
            .expect("firefox")
            .contains("HttpsOnly")
    );

    ck_agent_config::set_fallback_https(&root, false).expect("close");
    assert!(!managed.join("30-ck-fallback.json").exists());
    assert_eq!(
        fs::read_to_string(&firefox).expect("firefox"),
        r#"{"policies": {}}"#
    );
}

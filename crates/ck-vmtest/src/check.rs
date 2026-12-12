//! Compares what the machine reported with what the stick's own settings say should happen.

use ck_protocol::{Settings, StickId, render_computer_name};
use ck_selftest::{Applied, Report};

pub struct ExpectedConfig {
    pub stick_id: StickId,
    pub settings: Settings,
    pub machine_number: Option<u32>,
}

impl ExpectedConfig {
    pub fn computer_name(&self) -> String {
        render_computer_name(
            &self.settings.branding.computer_name_pattern,
            &self.settings.team,
            &self.settings.site,
            self.machine_number.unwrap_or(1),
        )
    }
}

fn device_blocks(problems: &mut Vec<String>, settings: &Settings, applied: &Applied) {
    if applied.bluetooth_block_requested != settings.block_bluetooth {
        problems.push("the Bluetooth block does not match the settings".to_owned());
    }
    if settings.block_bluetooth && applied.bluetooth_blocked == Some(false) {
        problems.push("a Bluetooth radio is not blocked".to_owned());
    }
    if applied.usb_storage_block_requested != settings.block_usb_storage {
        problems.push("the USB storage block does not match the settings".to_owned());
    }
    if settings.block_usb_storage && applied.usb_storage_blocked != Some(true) {
        problems.push(
            "the USB storage device of the test machine is not shown to be blocked".to_owned(),
        );
    }
}

/// The reasons the machine does not match its settings. Empty means it matches.
#[must_use]
pub fn problems(config: &ExpectedConfig, report: &Report) -> Vec<String> {
    let mut problems = Vec::new();
    let settings = &config.settings;
    let applied = &report.applied;

    same(
        &mut problems,
        "stick id",
        Some(config.stick_id.as_str()),
        applied.stick_id.as_deref(),
    );
    same(
        &mut problems,
        "team",
        Some(settings.team.trim()),
        applied.team.as_deref(),
    );
    same(
        &mut problems,
        "site",
        Some(settings.site.trim()),
        applied.site.as_deref(),
    );
    same(
        &mut problems,
        "recording mode",
        Some(settings.recording.mode.as_str()),
        applied.recording_mode.as_deref(),
    );
    // With no sites chosen the agent keeps the image's own list, so there is nothing to compare.
    let expected_sites = normalized_sites(&settings.network.allowed_domains);
    if !expected_sites.is_empty() && applied.allowed_domains != expected_sites {
        problems.push(format!(
            "allowed sites are {:?}, expected {expected_sites:?}",
            applied.allowed_domains
        ));
    }
    let name = config.computer_name();
    same(
        &mut problems,
        "computer name",
        Some(name.as_str()),
        applied.computer_name.as_deref(),
    );
    same(
        &mut problems,
        "running host name",
        Some(name.as_str()),
        applied.running_hostname.as_deref(),
    );
    // Bookmarks and the home page are only judged when the admin chose them; otherwise the image's
    // own stay.
    let branding = &settings.branding;
    let titles: Vec<String> = branding.bookmarks.iter().map(|b| b.title.clone()).collect();
    if !titles.is_empty() && applied.firefox_bookmarks != titles {
        problems.push(format!(
            "Firefox bookmarks are {:?}, expected {titles:?}",
            applied.firefox_bookmarks
        ));
    }
    if let Some(home) = &branding.home_page {
        same(
            &mut problems,
            "Firefox home page",
            Some(home.as_str()),
            applied.firefox_home_page.as_deref(),
        );
    }
    let welcome = branding.welcome_text.trim();
    if !welcome.is_empty() {
        same(
            &mut problems,
            "welcome text",
            Some(welcome),
            applied.welcome_text.as_deref(),
        );
    }
    if branding.wallpaper.is_some() && applied.wallpaper_is_team_wallpaper != Some(true) {
        problems.push("the wallpaper on the stick is not the machine's team wallpaper".to_owned());
    }
    device_blocks(&mut problems, settings, applied);
    let wanted_ssid = settings.wifi.as_ref().map(|wifi| wifi.ssid.as_str());
    if applied.wifi_ssid.as_deref() != wanted_ssid {
        problems.push(format!(
            "the Wi-Fi network is {:?}, the settings say {wanted_ssid:?}",
            applied.wifi_ssid
        ));
    }
    if wanted_ssid.is_some() && applied.wifi_profile_private == Some(false) {
        problems.push("the Wi-Fi connection file can be read by other users".to_owned());
    }
    if applied.netlock_enforcing != Some(true) {
        problems.push(
            "the network lock has no rules in the kernel (or they do not drop by default)"
                .to_owned(),
        );
    }
    if !applied.config_hash_matches {
        problems.push("the stored copy of the settings does not match its hash".to_owned());
    }

    check_services(&mut problems, settings, report);
    check_languages(&mut problems, report);
    problems
}

/// Every language the image teaches must compile and run its hello-world (plan step 4.2).
fn check_languages(problems: &mut Vec<String>, report: &Report) {
    for lang in ["c", "cpp", "java", "python3", "kotlin"] {
        let name = format!("lang.{lang}");
        match report.checks.iter().find(|check| check.name == name) {
            None => problems.push(format!("the report has no check {name}")),
            Some(check) if !check.ok => problems.push(format!(
                "{name} failed: {}",
                check.detail.as_deref().unwrap_or("no detail")
            )),
            Some(_) => {}
        }
    }
}

fn check_services(problems: &mut Vec<String>, settings: &Settings, report: &Report) {
    let recording_on = settings.recording.mode.as_str() != "off";
    let enabled = &["enabled"];
    unit(problems, report, "ck-config", Some("active"), enabled);
    unit(
        problems,
        report,
        "ck-recorder",
        recording_on.then_some("active"),
        enabled,
    );
    // With no server address the service has nothing to do and ends at once, so it is only
    // expected to be running when the admin named a Hub.
    let reports = !settings.api.url.is_empty();
    unit(
        problems,
        report,
        "ck-uplink",
        reports.then_some("active"),
        enabled,
    );
    unit(problems, report, "ck-netlock", Some("active"), enabled);
    unit(problems, report, "squid", Some("active"), enabled);
    unit(problems, report, "ck-capture", Some("active"), enabled);
}

fn same(problems: &mut Vec<String>, what: &str, expected: Option<&str>, actual: Option<&str>) {
    if expected != actual {
        problems.push(format!("{what} is {actual:?}, expected {expected:?}"));
    }
}

/// Check the installation state and, when specified, the runtime state of a service.
fn unit(
    problems: &mut Vec<String>,
    report: &Report,
    name: &str,
    active: Option<&str>,
    enabled: &[&str],
) {
    let Some(state) = report.units.iter().find(|u| u.name == name) else {
        problems.push(format!("the report has nothing about {name}"));
        return;
    };
    if let Some(active) = active
        && state.active != active
    {
        problems.push(format!("{name} is {}, expected {active}", state.active));
    }
    if !enabled.contains(&state.enabled.as_str()) {
        problems.push(format!(
            "{name} is {}, expected {}",
            state.enabled,
            enabled.join(" or ")
        ));
    }
}

/// The sites as the agent writes them: lowercase, no leading dot, each once, in the given order.
/// The sites as the agent writes them: lowercased, sorted, once each, and without a name that
/// another entry covers.
fn normalized_sites(sites: &[String]) -> Vec<String> {
    let all: std::collections::BTreeSet<String> = sites
        .iter()
        .map(|site| site.trim_start_matches('.').to_ascii_lowercase())
        .collect();
    all.iter()
        .filter(|site| !all.iter().any(|wide| site.ends_with(&format!(".{wide}"))))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use ck_protocol::RecordingMode;
    use ck_selftest::UnitState;

    use super::*;

    fn config() -> ExpectedConfig {
        let mut settings = Settings {
            team: "Team A".to_owned(),
            site: "Lab 1".to_owned(),
            ..Settings::default()
        };
        settings.network.allowed_domains =
            vec!["Example.org".to_owned(), ".docs.example.org".to_owned()];
        settings.recording.mode = RecordingMode::Low;
        ExpectedConfig {
            stick_id: StickId::parse("03c9f556").expect("id"),
            machine_number: None,
            settings,
        }
    }

    fn state(name: &str, active: &str, enabled: &str) -> UnitState {
        UnitState {
            name: name.to_owned(),
            active: active.to_owned(),
            enabled: enabled.to_owned(),
        }
    }

    fn good_report() -> Report {
        Report {
            agent_version: "0.1.0".to_owned(),
            uptime_seconds: 12.0,
            applied: Applied {
                stick_id: Some("03c9f556".to_owned()),
                team: Some("Team A".to_owned()),
                site: Some("Lab 1".to_owned()),
                recording_mode: Some("low".to_owned()),
                allowed_domains: vec!["example.org".to_owned()],
                config_hash_matches: true,
                computer_name: Some("team-a-1".to_owned()),
                running_hostname: Some("team-a-1".to_owned()),
                netlock_enforcing: Some(true),
                ..Applied::default()
            },
            units: vec![
                state("ck-config", "active", "enabled"),
                state("ck-recorder", "active", "enabled"),
                state("ck-uplink", "inactive", "enabled"),
                state("ck-netlock", "active", "enabled"),
                state("squid", "active", "enabled"),
                state("ck-capture", "active", "enabled"),
            ],
            checks: ["c", "cpp", "java", "python3", "kotlin"]
                .map(|lang| ck_protocol::Check {
                    name: format!("lang.{lang}"),
                    ok: true,
                    detail: None,
                    duration_ms: 1,
                })
                .to_vec(),
        }
    }

    #[test]
    fn a_language_that_does_not_run_or_is_not_reported_is_a_problem() {
        let config = config();
        let mut report = good_report();
        report.checks[2].ok = false;
        report.checks[2].detail = Some("javac not found".to_owned());
        report.checks.retain(|check| check.name != "lang.kotlin");
        let found = problems(&config, &report);
        assert!(
            found
                .iter()
                .any(|p| p.contains("lang.java failed: javac not found")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|p| p.contains("no check lang.kotlin")),
            "{found:?}"
        );
    }

    #[test]
    fn a_machine_that_matches_its_settings_has_no_problems() {
        assert_eq!(problems(&config(), &good_report()), Vec::<String>::new());
    }

    #[test]
    fn every_difference_is_named() {
        let mut report = good_report();
        report.applied.team = Some("Other".to_owned());
        report.applied.allowed_domains = vec!["other.org".to_owned()];
        report.applied.config_hash_matches = false;
        report.units[1].active = "failed".to_owned();
        report.units[3].active = "failed".to_owned();
        let found = problems(&config(), &report);
        assert_eq!(found.len(), 5, "{found:?}");
        assert!(found.iter().any(|p| p.starts_with("team is")));
        assert!(found.iter().any(|p| p.contains("allowed sites")));
        assert!(found.iter().any(|p| p.contains("hash")));
        assert!(found.iter().any(|p| p.contains("ck-recorder is failed")));
        assert!(found.iter().any(|p| p.contains("ck-netlock is failed")));
    }

    #[test]
    fn a_lock_the_kernel_does_not_hold_is_a_problem() {
        for state in [Some(false), None] {
            let mut report = good_report();
            report.applied.netlock_enforcing = state;
            let found = problems(&config(), &report);
            assert_eq!(found.len(), 1, "{state:?}: {found:?}");
            assert!(found[0].contains("network lock"), "{found:?}");
        }
    }

    #[test]
    fn a_missing_service_in_the_report_is_a_problem() {
        let mut report = good_report();
        report.units.retain(|u| u.name != "ck-config");
        assert_eq!(
            problems(&config(), &report),
            ["the report has nothing about ck-config"]
        );
    }

    #[test]
    fn the_proxy_and_the_capture_service_must_be_running() {
        let mut report = good_report();
        report.units[4].active = "failed".to_owned();
        report.units[5].enabled = "disabled".to_owned();
        let found = problems(&config(), &report);
        assert!(
            found.iter().any(|p| p.contains("squid is failed")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|p| p.contains("ck-capture is disabled")),
            "{found:?}"
        );
    }

    #[test]
    fn with_recording_off_the_recorder_need_not_run() {
        let mut stick = config();
        stick.settings.recording.mode = RecordingMode::Off;
        let mut report = good_report();
        report.applied.recording_mode = Some("off".to_owned());
        report.units[1].active = "inactive".to_owned();
        assert_eq!(problems(&stick, &report), Vec::<String>::new());
    }

    #[test]
    fn the_bluetooth_block_is_checked_against_the_settings() {
        let mut settings_on = config();
        settings_on.settings.block_bluetooth = true;
        let mut report = good_report();
        assert!(
            !problems(&settings_on, &report).is_empty(),
            "block asked, not applied"
        );

        report.applied.bluetooth_block_requested = true;
        assert!(
            problems(&settings_on, &report).is_empty(),
            "no radio in the VM is fine"
        );
        report.applied.bluetooth_blocked = Some(false);
        assert!(
            !problems(&settings_on, &report).is_empty(),
            "a radio left on"
        );
        report.applied.bluetooth_blocked = Some(true);
        assert_eq!(problems(&settings_on, &report), Vec::<String>::new());
    }

    #[test]
    fn the_usb_storage_block_is_checked_against_the_settings() {
        let mut settings_on = config();
        settings_on.settings.block_usb_storage = true;
        let mut report = good_report();
        assert!(
            !problems(&settings_on, &report).is_empty(),
            "block asked, not applied"
        );

        report.applied.usb_storage_block_requested = true;
        assert!(
            !problems(&settings_on, &report).is_empty(),
            "no device seen is not a block"
        );
        report.applied.usb_storage_blocked = Some(false);
        assert!(
            !problems(&settings_on, &report).is_empty(),
            "a device left on"
        );
        report.applied.usb_storage_blocked = Some(true);
        assert_eq!(problems(&settings_on, &report), Vec::<String>::new());
    }

    #[test]
    fn the_wifi_profile_is_checked_against_the_settings() {
        let mut wanted = config();
        wanted.settings.wifi = Some(ck_protocol::Wifi {
            ssid: "Venue".to_owned(),
            password: None,
            security: None,
            hidden: false,
        });
        let mut report = good_report();
        assert!(!problems(&wanted, &report).is_empty(), "no profile yet");

        report.applied.wifi_ssid = Some("Venue".to_owned());
        report.applied.wifi_profile_private = Some(true);
        assert_eq!(problems(&wanted, &report), Vec::<String>::new());
        report.applied.wifi_profile_private = Some(false);
        assert!(!problems(&wanted, &report).is_empty(), "readable by others");

        // A profile left from an earlier boot is a problem when the settings have no network.
        assert_ne!(problems(&config(), &report), Vec::<String>::new());
    }

    #[test]
    fn the_computer_name_and_the_chosen_firefox_settings_are_checked() {
        let mut stick = config();
        stick.machine_number = Some(7);
        stick.settings.branding.bookmarks = vec![ck_protocol::Bookmark {
            title: "Judge".to_owned(),
            url: "https://judge.example/".to_owned(),
        }];
        stick.settings.branding.home_page = Some("https://judge.example/".to_owned());

        let mut report = good_report();
        report.applied.computer_name = Some("team-a-7".to_owned());
        report.applied.running_hostname = Some("ubuntu".to_owned());
        report.applied.firefox_bookmarks = vec!["Other".to_owned()];
        report.applied.firefox_home_page = None;
        let found = problems(&stick, &report);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().any(|p| p.starts_with("running host name is")));
        assert!(found.iter().any(|p| p.contains("bookmarks")));
        assert!(found.iter().any(|p| p.contains("home page")));

        report.applied.running_hostname = Some("team-a-7".to_owned());
        report.applied.firefox_bookmarks = vec!["Judge".to_owned()];
        report.applied.firefox_home_page = Some("https://judge.example/".to_owned());
        assert_eq!(problems(&stick, &report), Vec::<String>::new());
    }

    #[test]
    fn the_welcome_text_and_the_wallpaper_are_checked_when_chosen() {
        let mut stick = config();
        stick.settings.branding.welcome_text = "  Good luck!  ".to_owned();
        stick.settings.branding.wallpaper = Some("wall.png".to_owned());

        let mut report = good_report();
        report.applied.welcome_text = Some("Other".to_owned());
        report.applied.wallpaper_is_team_wallpaper = Some(false);
        let found = problems(&stick, &report);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().any(|p| p.starts_with("welcome text is")));
        assert!(found.iter().any(|p| p.contains("wallpaper")));

        report.applied.welcome_text = Some("Good luck!".to_owned());
        report.applied.wallpaper_is_team_wallpaper = Some(true);
        assert_eq!(problems(&stick, &report), Vec::<String>::new());
    }

    #[test]
    fn the_uplink_must_run_only_when_a_server_is_named() {
        // The default settings name no server: a service that has stopped is right.
        assert_eq!(problems(&config(), &good_report()), Vec::<String>::new());

        let mut stick = config();
        "http://10.0.2.2:8088".clone_into(&mut stick.settings.api.url);
        let found = problems(&stick, &good_report());
        assert_eq!(found, ["ck-uplink is inactive, expected active"]);

        let mut report = good_report();
        report.units[2].active = "active".to_owned();
        assert_eq!(problems(&stick, &report), Vec::<String>::new());

        report.units[2].enabled = "disabled".to_owned();
        assert_eq!(
            problems(&stick, &report),
            ["ck-uplink is disabled, expected enabled"]
        );
    }
}

//! What a Hub command does to this machine. The checks that decide whether it may run are in
//! `ck-agent-uplink`; by the time a command gets here it is signed, current and new.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use ck_agent_uplink::Executor;
use ck_protocol::{Action, Timestamp};

/// Runs the commands with the system's own tools: `loginctl`, `systemctl` and `notify-send`. Every
/// argument is passed as an argument, never through a shell, so the text of a message cannot run
/// anything.
#[derive(Default)]
pub struct SystemExecutor<'a> {
    pub self_tests: Option<&'a crate::self_test::Scheduler>,
    /// The last seconds of the screen, for the picture of an alert.
    pub frames: Option<&'a crate::frames::Frames>,
}

impl Executor for SystemExecutor<'_> {
    fn run(&self, action: &Action) -> Result<(), String> {
        match action {
            Action::Message { text } => organiser_message(text),
            Action::LockScreen => screen_command(false),
            Action::UnlockScreen => screen_command(true),
            // Delayed, so the acknowledgement reaches the Hub before the network goes down.
            Action::Shutdown => run(
                "systemd-run",
                &[
                    "--on-active=10s",
                    "--timer-property=AccuracySec=1s",
                    "systemctl",
                    "poweroff",
                ],
            ),
            Action::StartRecording => start_recording(Path::new("/")),
            // Until the next start or boot. The recording settings stay as they are.
            Action::StopRecording => run("systemctl", &["--no-ask-password", "stop", RECORDER]),
            Action::SelfTest => self
                .self_tests
                .ok_or_else(|| "the self-test scheduler is unavailable".to_owned())?
                .request(crate::now()),
            _ => Err("This agent does not recognise that command.".to_owned()),
        }
    }

    fn reload_proxy(&self) -> Result<(), String> {
        // The reload is only a signal, so the check comes first: a proxy that reads a bad file dies.
        // Both are timed, so a hang cannot stop the heartbeats.
        run("timeout", &["-k", "5", "30", "squid", "-k", "parse"])?;
        // Only a proxy that died is started again, which brings it back with the old list after a
        // failure. One that was stopped on purpose (the CA renewal) stays stopped: the reload fails.
        let died = run("systemctl", &["is-failed", "--quiet", "squid.service"]).is_ok();
        let verb = if died { "restart" } else { "reload" };
        run(
            "timeout",
            &[
                "-k",
                "5",
                "60",
                "systemctl",
                "--no-ask-password",
                verb,
                "squid.service",
            ],
        )?;
        // A proxy that dies reading the new list does so just after the signal.
        std::thread::sleep(std::time::Duration::from_secs(2));
        run("systemctl", &["is-active", "--quiet", "squid.service"])
    }

    fn picture(&self) -> Result<Vec<u8>, String> {
        // A screen that does not answer must not hold up heartbeats and reports.
        let output = Command::new("timeout")
            .args(["-k", "5", "15", "/usr/local/bin/ck-screenshot"])
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("The screenshot helper could not be run: {e}"))?;
        if output.status.success() && !output.stdout.is_empty() {
            Ok(output.stdout)
        } else {
            Err(format!(
                "The screenshot helper ended with {}.",
                output.status
            ))
        }
    }

    fn picture_at(&self, at: Timestamp) -> Result<(Vec<u8>, Timestamp), String> {
        if let Some((taken, jpeg)) = self.frames.and_then(|frames| frames.at(at)) {
            return Ok((jpeg, taken));
        }
        let jpeg = self.picture()?;
        Ok((jpeg, Timestamp::from(time::OffsetDateTime::now_utc())))
    }
}

const RECORDER: &str = "ck-recorder.service";

/// Starts the recorder with the mode in the stick's settings. A mode of `off` is refused, so a start
/// can never record where the settings say it must not.
fn start_recording(root: &Path) -> Result<(), String> {
    let conf = fs::read_to_string(root.join("etc/ck/recording.conf")).unwrap_or_default();
    if recording_mode(&conf) == "off" {
        return Err("Recording is switched off in the settings of this stick.".to_owned());
    }
    run("systemctl", &["--no-ask-password", "start", RECORDER])
}

/// The `MODE=` of the recorder's settings file; `low`, the recorder's default, when there is none.
fn recording_mode(conf: &str) -> &str {
    conf.lines()
        .filter_map(|line| line.trim().strip_prefix("MODE="))
        .next_back()
        .map_or("low", |mode| mode.trim().trim_matches(['"', '\'']))
}

/// Keeps a message for the messages window, which opens it maximized. An image without the window
/// shows a notice instead.
fn organiser_message(text: &str) -> Result<(), String> {
    let root = Path::new("/");
    if !root.join("usr/local/bin/ck-messages").is_file() {
        return notify("Organisers", text, "ck-organiser", ORGANISER_MS);
    }
    let at = Timestamp::from(time::OffsetDateTime::now_utc());
    ck_agent_uplink::keep_message(root, ck_agent_uplink::Sender::Organisers, text, at)
        .map_err(|e| e.to_string())
}

fn screen_command(unlock: bool) -> Result<(), String> {
    let root = Path::new("/");
    if ck_agent_uplink::screen_unlock_supported(root) {
        let unit = if unlock {
            "ck-screen@unlock.service"
        } else {
            "ck-screen@lock.service"
        };
        return run("systemctl", &["--no-ask-password", "start", unit]);
    }
    let keeper_image = fs::read_to_string(root.join("etc/ck/image-version"))
        .is_ok_and(|version| version.starts_with("keeper-os "));
    if unlock || keeper_image {
        return Err("This image does not include the Keeper screen service.".to_owned());
    }
    // Keep the stock desktop lock behavior on images without the Keeper screen service.
    run("loginctl", &["lock-sessions"])
}

/// Runs a program to its end; the error says which program and why it failed.
pub(crate) fn run(program: &str, arguments: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(arguments)
        .status()
        .map_err(|e| format!("The program {program} could not be run: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("The program {program} ended with {status}."))
    }
}

/// Runs a program for a few seconds at most and returns what it printed. The time limit means a hung
/// program cannot stall the heartbeats. English output (`LC_ALL=C`), so the parsers see the same words everywhere.
pub(crate) fn capture(program: &str, arguments: &[&str]) -> Result<String, String> {
    capture_for(4, program, arguments)
}

/// [`capture`] with its own time limit in seconds (the self-test compiles programs).
pub(crate) fn capture_for(
    seconds: u64,
    program: &str,
    arguments: &[&str],
) -> Result<String, String> {
    let output = program_output(seconds, program, arguments)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "The program {program} ended with {}.",
            output.status
        ))
    }
}

pub(crate) fn program_output(
    seconds: u64,
    program: &str,
    arguments: &[&str],
) -> Result<std::process::Output, String> {
    Command::new("timeout")
        .args(["-k", "1", &seconds.to_string(), program])
        .args(arguments)
        .env("LC_ALL", "C")
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("The program {program} could not be run: {e}"))
}

/// Shows a notice of the agent itself, not a message an organiser wrote.
pub fn tell_contestant(text: &str) -> Result<(), String> {
    notify("Contest Keeper", text, "ck-agent", WARNING_MS)
}

/// Like `tell_contestant`, but replaces only an earlier countdown notice, never a Hub notice.
pub fn tell_countdown(text: &str) -> Result<(), String> {
    notify("Contest Keeper", text, "ck-countdown", WARNING_MS)
}

/// How long a notice of the agent stays up. Never "critical" urgency: the notification daemon keeps
/// those on screen until clicked, over the contest page, and a new one stacks on top of the old.
const WARNING_MS: u32 = 45_000;
/// An organiser's text stays a little longer; the Messages window keeps it after the notice is gone.
const ORGANISER_MS: u32 = 60_000;

/// The `notify-send` arguments: normal urgency with an expiry, and a synchronous tag so a repeat
/// with the same tag replaces the notice on screen instead of stacking.
fn notify_send_args(title: &str, text: &str, tag: &str, expire_ms: u32) -> Vec<String> {
    vec![
        "notify-send".to_owned(),
        "--app-name=Contest Keeper".to_owned(),
        "--urgency=normal".to_owned(),
        format!("--expire-time={expire_ms}"),
        format!("--hint=string:x-canonical-private-synchronous:{tag}"),
        "--".to_owned(),
        title.to_owned(),
        text.to_owned(),
    ]
}

/// Shows `text` under `title` on the screen of the person at the machine. The agent runs as root, so
/// it speaks to the session bus of the logged-in user.
fn notify(title: &str, text: &str, tag: &str, expire_ms: u32) -> Result<(), String> {
    let output = Command::new("loginctl")
        .args(["list-sessions", "--no-legend"])
        .output()
        .map_err(|e| format!("The program loginctl could not be run: {e}"))?;
    let listing = String::from_utf8_lossy(&output.stdout);
    let (uid, user) = desktop_session(&listing)
        .ok_or_else(|| "No user is currently signed in at the screen.".to_owned())?;
    let bus = format!("DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus");
    // A desktop that does not answer must not hold up heartbeats and reports: give up after 10 s.
    let mut arguments = vec![
        "10",
        "runuser",
        "-u",
        user.as_str(),
        "--",
        "env",
        bus.as_str(),
    ];
    let send = notify_send_args(title, text, tag, expire_ms);
    arguments.extend(send.iter().map(String::as_str));
    run("timeout", &arguments)
}

/// The user at the screen, from `loginctl list-sessions --no-legend` (columns: session, uid, user,
/// seat, tty). A graphical login has a seat; a remote or system session has none. Root and system
/// users are skipped.
fn desktop_session(listing: &str) -> Option<(u32, String)> {
    for line in listing.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let [_, uid, user, seat, ..] = columns.as_slice() else {
            continue;
        };
        let Ok(uid) = uid.parse::<u32>() else {
            continue;
        };
        if uid >= 1000 && seat.starts_with("seat") {
            return Some((uid, (*user).to_owned()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorder_mode_is_read_from_its_settings() {
        assert_eq!(recording_mode("MODE=off\n"), "off");
        assert_eq!(
            recording_mode("# c\nMODE=\"standard\"\nSTART_DELAY=60\n"),
            "standard"
        );
        assert_eq!(recording_mode("START_DELAY=60\n"), "low");
        assert_eq!(recording_mode(""), "low");
    }

    #[test]
    fn a_start_is_refused_where_the_settings_switch_recording_off() {
        let root = tempfile::tempdir().expect("temp dir");
        fs::create_dir_all(root.path().join("etc/ck")).expect("folder");
        fs::write(root.path().join("etc/ck/recording.conf"), "MODE=off\n").expect("settings");
        let error = start_recording(root.path()).expect_err("refused");
        assert!(error.contains("switched off"));
    }

    #[test]
    fn a_notice_expires_replaces_its_tag_and_is_never_critical() {
        let args = notify_send_args("T", "x", "ck-agent", WARNING_MS).join(" ");
        assert!(args.contains("--urgency=normal"));
        assert!(!args.contains("critical"));
        assert!(args.contains("--expire-time=45000"));
        assert!(args.contains("x-canonical-private-synchronous:ck-agent"));
    }

    #[test]
    fn finds_the_user_at_the_screen() {
        let listing = "  c1 1000 contestant seat0 tty7\n  c2 0 root - pts/0\n";
        assert_eq!(
            desktop_session(listing),
            Some((1000, "contestant".to_owned()))
        );
    }

    #[test]
    fn skips_remote_system_and_unreadable_sessions() {
        assert_eq!(desktop_session("  c2 0 root seat0 tty1\n"), None);
        assert_eq!(desktop_session("  c3 1001 ana - pts/1\n"), None);
        assert_eq!(desktop_session("garbage\n\n"), None);
        assert_eq!(desktop_session(""), None);
    }
}

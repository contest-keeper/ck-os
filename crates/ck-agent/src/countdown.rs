use ck_countdown::{Countdown, FILE};
use ck_protocol::{ContestWindow, Timestamp};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

pub fn show(line: bool) -> ExitCode {
    if !line {
        return match std::process::Command::new("/usr/bin/python3")
            .args(["-c", include_str!("countdown_window.py")])
            .status()
        {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(error) => {
                tracing::error!("cannot open the countdown window: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let markup = Countdown::read(Path::new(FILE)).map_or_else(
        || " ".to_owned(),
        |display| format!("\u{a0}{}\u{a0}", display.markup(crate::now())),
    );
    // This is the panel plugin's output, not an agent log.
    #[allow(clippy::print_stdout)]
    {
        println!("<txt>{markup}</txt>");
    }
    ExitCode::SUCCESS
}

/// An offset that changes by less than this is the reply's travel time, not a different clock.
const OFFSET_STEP_MS: u64 = 1_000;

/// The moment halfway between sending the request and getting the reply: the Hub stamped its
/// time somewhere between the two, so this is wrong by half the round trip at most.
pub fn midpoint(sent: Timestamp, received: Timestamp) -> Timestamp {
    let (sent, received) = (sent.as_offset_date_time(), received.as_offset_date_time());
    Timestamp::from(sent + (received - sent) / 2)
}

pub struct Display<'a> {
    root: &'a Path,
    current: Option<Countdown>,
    offset_ms: Option<i64>,
}

impl<'a> Display<'a> {
    pub fn new(root: &'a Path, window: Option<ContestWindow>, once: bool) -> Self {
        let path = root.join(FILE.trim_start_matches('/'));
        let current = Countdown::read(&path);
        if !once
            && let Err(error) = std::thread::Builder::new()
                .name("countdown-notices".to_owned())
                .spawn(move || notify(&path))
        {
            tracing::warn!("cannot start the countdown notices: {error}");
        }
        let offset_ms = current
            .filter(|display| !display.approx)
            .map(|display| display.offset_ms);
        let mut display = Self {
            root,
            current,
            offset_ms,
        };
        display.update(window, None, crate::now());
        display
    }

    pub fn offset_ms(&self) -> Option<i64> {
        self.offset_ms.and_then(i64::checked_neg)
    }

    pub fn update(
        &mut self,
        window: Option<ContestWindow>,
        hub: Option<Timestamp>,
        received: Timestamp,
    ) {
        if let Some(hub) = hub {
            let offset = hub.as_offset_date_time() - received.as_offset_date_time();
            let learned = i64::try_from(offset.whole_milliseconds()).ok();
            // The reply time moves by a few milliseconds every heartbeat. Keep the old offset
            // until it really moved, so the file is not rewritten and the seconds do not jitter.
            let moved = match (self.offset_ms, learned) {
                (Some(old), Some(new)) => old.abs_diff(new) > OFFSET_STEP_MS,
                _ => true,
            };
            if moved {
                self.offset_ms = learned;
            }
        }
        let next = window.map(|window| Countdown::new(window, self.offset_ms));
        if next != self.current {
            let root = ck_agent_config::Root::new(self.root);
            match ck_agent_config::publish_countdown(&root, window, self.offset_ms) {
                Ok(()) => self.current = next,
                Err(error) => tracing::warn!("cannot update the countdown: {error}"),
            }
        }
    }
}

#[derive(Default)]
struct Notices {
    end: Option<Timestamp>,
    sent: Option<i64>,
}

impl Notices {
    /// The notice that is due, as the threshold it belongs to (5 or 15). It is told with the time
    /// that really is left, see `minutes_left`.
    fn due(&mut self, display: Countdown, local: Timestamp) -> Option<i64> {
        if self.end != Some(display.window.end) {
            self.end = Some(display.window.end);
            self.sent = None;
        }
        let now = display.time(local);
        let remaining = display.window.end.as_offset_date_time() - now;
        if now < display.window.start.as_offset_date_time() || !remaining.is_positive() {
            return None;
        }
        // After a gap, skip an out-of-date notice when the next one is already due.
        [5, 15].into_iter().find(|minutes| {
            remaining <= time::Duration::minutes(*minutes)
                && self.sent.is_none_or(|sent| *minutes < sent)
        })
    }
}

/// Whole minutes left, rounded up, at least 1: a notice that starts late must not claim more time than is left.
fn minutes_left(display: Countdown, local: Timestamp) -> i64 {
    let remaining = display.window.end.as_offset_date_time() - display.time(local);
    (remaining.whole_seconds() + 59).div_euclid(60).max(1)
}

/// Waits this long after a notice could not be shown (nobody is signed in), instead of retrying every second.
const FAILED_NOTICE_WAIT: Duration = Duration::from_secs(10);

fn notify(path: &Path) {
    let mut notices = Notices::default();
    loop {
        let mut wait = Duration::from_secs(1);
        if let Some(display) = Countdown::read(path)
            && let Some(threshold) = notices.due(display, crate::now())
        {
            let minutes = minutes_left(display, crate::now());
            if crate::hub_commands::tell_contestant(&format!(
                "{minutes} minute{} remaining in the contest.",
                if minutes == 1 { "" } else { "s" }
            ))
            .is_ok()
            {
                notices.sent = Some(threshold);
            } else {
                wait = FAILED_NOTICE_WAIT;
            }
        }
        std::thread::sleep(wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> Timestamp {
        value.parse().expect("timestamp")
    }

    #[test]
    fn sends_each_live_warning_once_and_uses_the_extended_end() {
        let mut notices = Notices::default();
        let mut display = Countdown::new(
            ContestWindow {
                start: at("2026-12-09T10:00:00Z"),
                end: at("2026-12-09T11:00:00Z"),
            },
            None,
        );
        for (now, due) in [
            ("2026-12-09T10:44:59Z", None),
            ("2026-12-09T10:45:00Z", Some(15)),
            ("2026-12-09T10:45:01Z", None),
            ("2026-12-09T10:55:00Z", Some(5)),
            ("2026-12-09T10:54:59Z", None),
            ("2026-12-09T11:00:00Z", None),
        ] {
            assert_eq!(notices.due(display, at(now)), due);
            notices.sent = due.or(notices.sent);
        }
        display.window.end = at("2026-12-09T11:30:00Z");
        assert_eq!(notices.due(display, at("2026-12-09T11:27:00Z")), Some(5));
    }

    #[test]
    fn a_notice_names_the_time_that_is_left_not_its_threshold() {
        let long = Countdown::new(
            ContestWindow {
                start: at("2026-12-09T10:00:00Z"),
                end: at("2026-12-09T11:00:00Z"),
            },
            None,
        );
        // A restart with 7 minutes left belongs to the 15 minute notice but must say 7.
        assert_eq!(
            Notices::default().due(long, at("2026-12-09T10:53:00Z")),
            Some(15)
        );
        assert_eq!(minutes_left(long, at("2026-12-09T10:53:00Z")), 7);
        assert_eq!(minutes_left(long, at("2026-12-09T10:45:00Z")), 15);
        assert_eq!(minutes_left(long, at("2026-12-09T10:55:00Z")), 5);
        assert_eq!(minutes_left(long, at("2026-12-09T10:59:40Z")), 1);
        let short = Countdown::new(
            ContestWindow {
                start: at("2026-12-09T10:00:00Z"),
                end: at("2026-12-09T10:10:00Z"),
            },
            None,
        );
        assert_eq!(minutes_left(short, at("2026-12-09T10:00:00Z")), 10);
    }

    #[test]
    fn the_offset_is_kept_until_it_really_moves_and_the_file_is_written_once() {
        let dir = tempfile::tempdir().expect("dir");
        let window = ContestWindow {
            start: at("2026-12-09T10:00:00Z"),
            end: at("2026-12-09T11:00:00Z"),
        };
        let mut display = Display::new(dir.path(), Some(window), true);
        let received = at("2026-12-09T09:00:00Z");
        display.update(Some(window), Some(at("2026-12-09T09:00:05Z")), received);
        assert_eq!(display.offset_ms(), Some(-5_000));
        let file = dir.path().join(FILE.trim_start_matches('/'));
        let first = std::fs::read(&file).expect("published");
        std::fs::write(&file, b"touched").expect("marker");
        // 300 ms of change is travel time: no new offset, no rewrite.
        display.update(Some(window), Some(at("2026-12-09T09:00:05.3Z")), received);
        assert_eq!(display.offset_ms(), Some(-5_000));
        assert_eq!(std::fs::read(&file).expect("file"), b"touched");
        display.update(Some(window), Some(at("2026-12-09T09:00:08Z")), received);
        assert_eq!(display.offset_ms(), Some(-8_000));
        assert_ne!(std::fs::read(&file).expect("rewritten"), first);
    }

    #[test]
    fn the_reply_time_is_the_middle_of_the_round_trip() {
        assert_eq!(
            midpoint(at("2026-12-09T09:00:00Z"), at("2026-12-09T09:00:04Z")),
            at("2026-12-09T09:00:02Z")
        );
    }
}

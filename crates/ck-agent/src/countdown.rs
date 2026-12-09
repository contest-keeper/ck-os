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
            self.offset_ms = i64::try_from(offset.whole_milliseconds()).ok();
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

fn notify(path: &Path) {
    let mut notices = Notices::default();
    loop {
        if let Some(display) = Countdown::read(path)
            && let Some(minutes) = notices.due(display, crate::now())
            && crate::hub_commands::tell_contestant(&format!(
                "{minutes} minutes remaining in the contest."
            ))
            .is_ok()
        {
            notices.sent = Some(minutes);
        }
        std::thread::sleep(Duration::from_secs(1));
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
}

//! Contest countdown data and text shared by the desktop surfaces.

use ck_protocol::{ContestWindow, Timestamp};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use time::{Duration, OffsetDateTime};

pub const FILE: &str = "/run/ck/countdown.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Countdown {
    #[serde(flatten)]
    pub window: ContestWindow,
    pub offset_ms: i64,
    pub approx: bool,
}

impl Countdown {
    pub fn new(window: ContestWindow, offset_ms: Option<i64>) -> Self {
        Self {
            window,
            offset_ms: offset_ms.unwrap_or_default(),
            approx: offset_ms.is_none(),
        }
    }

    pub fn read(path: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(1024)
            .read_to_end(&mut bytes)
            .ok()?;
        // A missing or malformed file cannot describe a real contest window.
        let countdown: Self = serde_json::from_slice(&bytes).ok()?;
        (bytes.len() < 1024 && countdown.window.is_valid()).then_some(countdown)
    }

    pub fn time(self, local: Timestamp) -> OffsetDateTime {
        local
            .as_offset_date_time()
            .saturating_add(Duration::milliseconds(self.offset_ms))
    }

    pub fn markup(self, local: Timestamp) -> String {
        let now = self.time(local);
        let until_start = self.window.start.as_offset_date_time() - now;
        let until_end = self.window.end.as_offset_date_time() - now;
        let text = if until_start.is_positive() {
            timer("Starts in", until_start)
        } else if until_end.is_positive() {
            timer("Ends in", until_end)
        } else {
            "Contest over".to_owned()
        };
        let mark = if self.approx { "≈ " } else { "" };
        if !until_start.is_positive()
            && until_end.is_positive()
            && until_end <= Duration::minutes(15)
        {
            format!(
                "<span foreground=\"#c0362c\" background=\"#fff5f5\">\u{a0}{mark}{text}\u{a0}</span>"
            )
        } else {
            format!("{mark}{text}")
        }
    }
}

fn timer(label: &str, left: Duration) -> String {
    let seconds = left.whole_seconds() + i64::from(left.subsec_nanoseconds() > 0);
    format!(
        "{label} {}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> Timestamp {
        value.parse().expect("timestamp")
    }

    #[test]
    fn displays_each_phase_using_the_hub_offset_and_marks_an_estimate() {
        let window = ContestWindow {
            start: at("2026-12-09T10:00:00Z"),
            end: at("2026-12-09T12:00:00Z"),
        };
        let display = Countdown::new(window, Some(-3_600_000));
        for (local, text) in [
            ("2026-12-09T10:47:30Z", "Starts in 0:12:30"),
            ("2026-12-09T11:36:15Z", "Ends in 1:23:45"),
            (
                "2026-12-09T12:45:00Z",
                "<span foreground=\"#c0362c\" background=\"#fff5f5\">\u{a0}Ends in 0:15:00\u{a0}</span>",
            ),
            (
                "2026-12-09T12:59:59.9Z",
                "<span foreground=\"#c0362c\" background=\"#fff5f5\">\u{a0}Ends in 0:00:01\u{a0}</span>",
            ),
            ("2026-12-09T13:00:00Z", "Contest over"),
        ] {
            assert_eq!(display.markup(at(local)), text);
        }
        assert_eq!(
            Countdown::new(window, None).markup(at("2026-12-09T09:47:30Z")),
            "≈ Starts in 0:12:30"
        );
    }
}

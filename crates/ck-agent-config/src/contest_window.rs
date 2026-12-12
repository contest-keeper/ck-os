//! The latest signed window belongs to the applied revision of the stick settings.

use ck_countdown::{Countdown, FILE};
use ck_protocol::{ContestWindow, Timestamp};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::apply::write;
use crate::root::{Root, remove};

const SAVED_WINDOW: &str = "/var/lib/ck/config/contest-window.json";

#[derive(Serialize, Deserialize)]
struct UpdatedWindow {
    settings_sha256: String,
    issued_at: Timestamp,
    window: ContestWindow,
}

fn saved(root: &Root, settings_sha256: &str) -> Option<UpdatedWindow> {
    let bytes = std::fs::read(root.path(SAVED_WINDOW)).ok()?;
    let update: UpdatedWindow = serde_json::from_slice(&bytes).ok()?;
    // An override must not carry into the next contest when settings are replaced.
    (update.settings_sha256 == settings_sha256 && update.window.is_valid()).then_some(update)
}

pub fn effective_contest_window(
    root: &Root,
    settings_sha256: &str,
    configured: Option<ContestWindow>,
) -> Option<ContestWindow> {
    saved(root, settings_sha256)
        .map(|update| update.window)
        .or(configured)
}

pub fn keep_contest_window(
    root: &Root,
    settings_sha256: &str,
    issued_at: Timestamp,
    window: ContestWindow,
) -> Result<(), Error> {
    // The signed command is checked by the protocol, but `saved` ignores an invalid window silently:
    // refuse here, so the Hub is not told Ok for a window that is never used.
    if !window.is_valid() {
        return Err(Error::SettingsUnreadable(
            "the contest window is not valid".to_owned(),
        ));
    }
    // A delayed reply cannot take precedence over a later extension already applied.
    if saved(root, settings_sha256).is_some_and(|update| update.issued_at > issued_at) {
        return Ok(());
    }
    let update = UpdatedWindow {
        settings_sha256: settings_sha256.to_owned(),
        issued_at,
        window,
    };
    let bytes = serde_json::to_vec(&update)
        .map_err(|error| Error::io("encoding the contest window", error.into()))?;
    write(root, SAVED_WINDOW, &bytes, 0o600)
}

pub fn publish_countdown(
    root: &Root,
    window: Option<ContestWindow>,
    offset_ms: Option<i64>,
) -> Result<(), Error> {
    let Some(window) = window else {
        return remove(root, FILE);
    };
    let bytes = serde_json::to_vec(&Countdown::new(window, offset_ms))
        .map_err(|error| Error::io("encoding the countdown", error.into()))?;
    write(root, FILE, &bytes, 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_window_is_refused_not_kept_as_ok() {
        let dir = tempfile::tempdir().expect("dir");
        let root = Root::new(dir.path());
        let at: Timestamp = "2026-12-09T09:00:00Z".parse().expect("time");
        let reversed = ContestWindow {
            start: "2026-12-09T12:00:00Z".parse().expect("start"),
            end: "2026-12-09T10:00:00Z".parse().expect("end"),
        };
        assert!(keep_contest_window(&root, "sha", at, reversed).is_err());
        assert!(
            !dir.path()
                .join(SAVED_WINDOW.trim_start_matches('/'))
                .exists()
        );
    }
}

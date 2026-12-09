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

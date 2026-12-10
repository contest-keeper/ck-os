//! The approved pause: the screen is locked with the organiser's text until the time runs out or a
//! `resume` arrives. The state is a file, so a restart of the agent neither forgets the pause nor
//! keeps the lock for ever: [`Uplink::end_pause_if_due`] runs every round and reads `ends_at` from it.

use std::fs;
use std::time::Duration;

use ck_protocol::{Action, EventKind, PauseReport, PauseState, Timestamp};
use serde::{Deserialize, Serialize};

use crate::{Executor, Queue, Uplink, write_atomically};

const STATE_FILE: &str = "var/lib/ck/pause.json";
/// The text the sign-in screen shows while the pause lasts (`ck-greeter`). The folder is world readable.
const TEXT_FILE: &str = "run/ck/pause.txt";

#[derive(Serialize, Deserialize)]
struct State {
    ends_at: Timestamp,
}

impl Uplink {
    /// Locks the screen with the pause text and queues the `started` event. A pause that is already
    /// running is refused rather than extended, so one command never silently changes another.
    pub(crate) fn start_pause(
        &self,
        queue: &Queue,
        executor: &dyn Executor,
        command_id: &str,
        minutes: u16,
        reason: Option<&str>,
        now: Timestamp,
    ) -> Result<(), String> {
        if self.pause_state().is_some() {
            return Err("the stick is already paused".to_owned());
        }
        let ends_at = Timestamp::from(
            now.as_offset_date_time() + Duration::from_secs(u64::from(minutes) * 60),
        );
        let mut text = String::from("Paused by the organiser");
        if let Some(reason) = reason {
            text.push_str("\n\n");
            text.push_str(reason);
        }
        let io = |error: std::io::Error| error.to_string();
        let text_path = self.root.join(TEXT_FILE);
        fs::create_dir_all(text_path.parent().expect("a file has a folder")).map_err(io)?;
        fs::write(&text_path, text).map_err(io)?;
        // The state first: if the agent dies after the lock, the next round still ends the pause.
        let state = serde_json::to_vec(&State { ends_at }).expect("the state serializes");
        let kept = write_atomically(&self.root.join(STATE_FILE), &state);
        let outcome = kept
            .map_err(|error| error.to_string())
            .and_then(|()| executor.run(&Action::LockScreen));
        if let Err(error) = outcome {
            let _ = fs::remove_file(&text_path);
            let _ = fs::remove_file(self.root.join(STATE_FILE));
            return Err(error);
        }
        self.pause_event(queue, PauseState::Started, Some(command_id), now);
        Ok(())
    }

    /// Ends a pause before its time.
    pub(crate) fn resume(
        &self,
        queue: &Queue,
        executor: &dyn Executor,
        now: Timestamp,
    ) -> Result<(), String> {
        if self.pause_state().is_none() {
            return Err("the stick is not paused".to_owned());
        }
        self.finish_pause(queue, executor, now)
    }

    /// Ends the pause when its time is over. Called every round; a failed unlock is tried again.
    pub fn end_pause_if_due(&self, queue: &Queue, executor: &dyn Executor, now: Timestamp) {
        if self.pause_state().is_some_and(|state| state.ends_at <= now)
            && let Err(error) = self.finish_pause(queue, executor, now)
        {
            tracing::warn!("the pause cannot be ended yet: {error}");
        }
    }

    fn finish_pause(
        &self,
        queue: &Queue,
        executor: &dyn Executor,
        now: Timestamp,
    ) -> Result<(), String> {
        executor.run(&Action::UnlockScreen)?;
        let _ = fs::remove_file(self.root.join(TEXT_FILE));
        fs::remove_file(self.root.join(STATE_FILE)).map_err(|error| error.to_string())?;
        // After the state is gone: a failed queue push loses an event, never leaves the screen locked.
        self.pause_event(queue, PauseState::Ended, None, now);
        Ok(())
    }

    /// A missing or unreadable file counts as no pause, so a damaged one cannot lock the stick for ever.
    fn pause_state(&self) -> Option<State> {
        let bytes = fs::read(self.root.join(STATE_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn pause_event(
        &self,
        queue: &Queue,
        state: PauseState,
        command_id: Option<&str>,
        at: Timestamp,
    ) {
        let report = PauseReport {
            state,
            command_id: command_id.map(str::to_owned),
        };
        let payload = serde_json::to_value(&report).expect("a report serializes");
        let (stick, boot) = self.identity();
        if let Err(error) = queue.push(stick, boot, EventKind::Pause, payload, at) {
            tracing::warn!("the pause event cannot be queued: {error}");
        }
    }
}

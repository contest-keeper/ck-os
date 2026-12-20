//! Commands the Hub sends to the stick (message, lock and unlock the screen, shut down).
//!
//! They arrive in the reply to a heartbeat. Each one is checked before anything runs: the signature,
//! the stick, the time window, and that its id was not run before. The design is in ck-protocol's
//! `docs/commands.md`. What a command does to the machine is behind [`Executor`], so the checks are
//! tested without touching a real system.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use ck_agent_config::Root;
use ck_protocol::{
    AckResult, Action, CommandAck, EventKind, GapCause, NetworkAlert, QueueGap, Refusal,
    SignedCommand, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::queue::write_atomically;
use crate::{Error, Queue, Uplink, keep_identity_required};

/// Where the ids of the commands already run are kept, next to the event queue.
const SEEN_FILE: &str = "var/lib/ck/queue/commands-seen.json";

/// More ids than this means something is flooding the stick with commands: it runs no more.
const MAX_SEEN: usize = 1000;

static NEXT_ALERT_SHOT: AtomicU64 = AtomicU64::new(1);

/// Which alert rule triggered a screenshot, used to disambiguate screenshot IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Blocked,
    Outside,
    Bluetooth,
}

impl AlertKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Outside => "outside",
            Self::Bluetooth => "bluetooth",
        }
    }
}

/// Builds a unique screenshot ID for an alert so concurrent alerts within the same second do not
/// overwrite each other.
#[must_use]
pub fn alert_screenshot_id(kind: AlertKind, at: Timestamp) -> String {
    let seq = NEXT_ALERT_SHOT.fetch_add(1, Ordering::Relaxed);
    format!(
        "alert-{}-{}-{seq}",
        kind.as_str(),
        at.as_offset_date_time().unix_timestamp()
    )
}

/// The reply to a heartbeat is not signed as a whole, so a man in the middle could pad it. A real
/// reply carries a few commands; the rest wait for the next heartbeat (the Hub sends them again).
const MAX_PER_REPLY: usize = 10;

/// Does what a command says. The real one runs system tools; a test uses a fake.
pub trait Executor {
    /// # Errors
    /// A short reason, shown in the log only. It is never sent to the Hub.
    fn run(&self, action: &Action) -> Result<(), String>;

    /// A JPEG of the screen, for [`Action::Screenshot`].
    ///
    /// # Errors
    /// A short reason, shown in the log only.
    fn picture(&self) -> Result<Vec<u8>, String> {
        Err("this machine cannot take a picture of its screen".to_owned())
    }

    /// A JPEG of the screen as it was at `at`, or as near to it as this machine can, and when it was
    /// taken. By default a fresh [`Executor::picture`].
    ///
    /// # Errors
    /// A short reason, shown in the log only.
    fn picture_at(&self, at: Timestamp) -> Result<(Vec<u8>, Timestamp), String> {
        let _ = at;
        let jpeg = self.picture()?;
        Ok((jpeg, Timestamp::from(time::OffsetDateTime::now_utc())))
    }

    /// Checks the proxy's configuration and makes the proxy read it, for
    /// the allowed-sites actions.
    ///
    /// # Errors
    /// A short reason, shown in the log only. The proxy still has its old list then.
    fn reload_proxy(&self) -> Result<(), String> {
        Err("this machine cannot reload its proxy".to_owned())
    }
}

#[derive(Serialize, Deserialize)]
struct Seen {
    id: String,
    /// The command is refused as expired after this time, so the id need not be kept longer.
    expires_at: Timestamp,
}

impl Uplink {
    /// Checks and runs the commands of one heartbeat reply, one after the other, and queues an
    /// acknowledgement event for each. Returns how many ran without a problem.
    ///
    /// `now` is the stick's clock.
    pub fn process_commands(
        &self,
        queue: &Queue,
        commands: &[SignedCommand],
        now: Timestamp,
        executor: &dyn Executor,
    ) -> usize {
        let mut ran = 0;
        let mut pictured = false;
        let started = Instant::now();
        for signed in commands.iter().take(MAX_PER_REPLY) {
            // An upload before this command may have taken long: it is checked against the time it runs.
            let at = Timestamp::from(now.as_offset_date_time() + started.elapsed());
            let Some(ack) = self.run_command(queue, signed, at, executor, &mut pictured) else {
                continue;
            };
            if ack.result == AckResult::Ok {
                ran += 1;
            }
            let payload = serde_json::to_value(&ack).expect("an ack always serializes");
            let (stick, boot) = self.identity();
            if let Err(error) = queue.push(stick, boot, EventKind::CommandAck, payload, at) {
                tracing::warn!(command = %ack.command_id, "the acknowledgement cannot be queued: {error}");
            }
        }
        ran
    }

    #[allow(clippy::too_many_lines)] // One check after the other, then one arm per action.
    fn run_command(
        &self,
        queue: &Queue,
        signed: &SignedCommand,
        now: Timestamp,
        executor: &dyn Executor,
        pictured: &mut bool,
    ) -> Option<CommandAck> {
        let command = &signed.command;
        let refuse = |reason: Refusal| {
            tracing::warn!(command = %command.id, %reason, "a command was refused");
            CommandAck {
                command_id: command.id.clone(),
                result: AckResult::Refused,
                refusal: Some(reason),
            }
        };
        let failed = || CommandAck {
            command_id: command.id.clone(),
            result: AckResult::Failed,
            refusal: None,
        };

        let signature = match &self.session {
            Some(session) => session.verify_command(signed),
            None => ck_crypto::verify_command(&self.config.token, signed),
        };
        if let Err(reason) = signature {
            return Some(refuse(reason));
        }
        if let Err(reason) = command.check(&self.config.stick_id, now) {
            return Some(refuse(reason));
        }

        let mut seen = load_seen(&self.root, now);
        if seen.iter().any(|entry| entry.id == command.id) {
            return Some(refuse(Refusal::Replayed));
        }
        if seen.len() >= MAX_SEEN {
            tracing::warn!(
                "too many commands in the last hour, not running {}",
                command.id
            );
            return Some(failed());
        }
        // One picture a reply: each upload holds up the next heartbeat. Left unanswered, and not yet marked as
        // run, the rest come again. Only a command that would really take a picture uses up the allowance.
        if command.action == Action::Screenshot && std::mem::replace(pictured, true) {
            return None;
        }
        // The id is kept before the command runs. A shutdown never returns, and a crash after the
        // run must not let the same command run again after the reboot.
        seen.push(Seen {
            id: command.id.clone(),
            expires_at: command.expires_at,
        });
        if let Err(error) = save_seen(&self.root, &seen) {
            tracing::warn!(
                "the list of run commands cannot be kept, so {} is not run: {error}",
                command.id
            );
            return Some(failed());
        }

        // The kind is logged, never the text of a message.
        tracing::info!(command = %command.id, kind = kind_of(&command.action), "running a Hub command");
        let outcome = match &command.action {
            // Done only when the Hub has the whole picture.
            Action::Screenshot => executor.picture().and_then(|jpeg| {
                self.upload_screenshot(&command.id, &jpeg)
                    .map_err(|error| error.to_string())
            }),
            Action::SetAllowedSites { sites } => ck_agent_config::apply_allowed_sites(
                &Root::new(&self.root),
                &self.config.settings,
                sites,
                &|| executor.reload_proxy(),
            ),
            Action::ReplaceAllowedSites { sites } => ck_agent_config::apply_replacement(
                &Root::new(&self.root),
                &self.config.settings,
                Some(sites),
                &|| executor.reload_proxy(),
            ),
            Action::ResetAllowedSites => ck_agent_config::apply_replacement(
                &Root::new(&self.root),
                &self.config.settings,
                None,
                &|| executor.reload_proxy(),
            ),
            Action::SetIdentityRequired { mode } => {
                keep_identity_required(&self.root, *mode).map_err(|error| error.to_string())
            }
            Action::Resend {
                boot_id,
                from_seq,
                to_seq,
            } => self
                .resend(queue, boot_id, *from_seq..=*to_seq, now)
                .map_err(|error| error.to_string()),
            Action::SetContestWindow { start, end } => {
                self.update_contest_window(*start, *end, command.issued_at)
            }
            Action::Note { text } => self.keep_note(text, now),
            Action::Pause { minutes, reason } => self.start_pause(
                queue,
                executor,
                &command.id,
                *minutes,
                reason.as_deref(),
                now,
            ),
            Action::Resume => self.resume(queue, executor, now),
            action => executor.run(action),
        };
        Some(match outcome {
            Ok(()) => CommandAck {
                command_id: command.id.clone(),
                result: AckResult::Ok,
                refusal: None,
            },
            Err(error) => {
                tracing::warn!(command = %command.id, "the command failed: {error}");
                failed()
            }
        })
    }

    /// Without `data_recipient` the note has nowhere to go, so the command fails rather than keep plaintext.
    fn keep_note(&self, text: &str, now: Timestamp) -> Result<(), String> {
        let recipient = self
            .config
            .settings
            .data_recipient
            .as_deref()
            .ok_or("the stick keeps no evidence")?;
        let item = serde_json::json!({"text": text});
        crate::evidence::append(&self.root, recipient, &self.boot_id, now, "note", &item)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn update_contest_window(
        &self,
        start: Timestamp,
        end: Timestamp,
        issued_at: Timestamp,
    ) -> Result<(), String> {
        ck_agent_config::keep_contest_window(
            &Root::new(&self.root),
            &self.settings_sha256,
            issued_at,
            ck_protocol::ContestWindow { start, end },
        )
        .map_err(|error| error.to_string())
    }
}

impl Uplink {
    fn resend(
        &self,
        queue: &Queue,
        boot_id: &str,
        range: std::ops::RangeInclusive<u64>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let (stick, boot) = self.identity();
        let require_signature =
            boot != boot_id && self.session_secret_id != ck_protocol::ENROL_SECRET_ID;
        for missing in queue.requeue(stick, boot_id, range, require_signature)? {
            let gap = QueueGap {
                boot_id: (boot != boot_id).then(|| boot_id.to_owned()),
                from_seq: *missing.start(),
                to_seq: *missing.end(),
                cause: GapCause::ResendMissing,
            };
            let payload = serde_json::to_value(gap).expect("a gap always serializes");
            queue.push(stick, boot, EventKind::QueueGap, payload, now)?;
        }
        Ok(())
    }

    /// Reports that the firewall blocked `what` at `at`: takes the picture of the screen at that moment, uploads it and queues a
    /// `network_alert` event that names the picture. The event is queued even when the picture could not be taken
    /// or sent (no screen, the Hub is away), without the picture, so the alert itself is never lost.
    ///
    /// # Errors
    /// [`Error::Queue`] when the event cannot be queued.
    pub fn network_alert(
        &self,
        queue: &Queue,
        executor: &dyn Executor,
        kind: AlertKind,
        what: &str,
        at: Timestamp,
    ) -> Result<(), Error> {
        let (screenshot, screenshot_at) = if self.enrolment_pending().unwrap_or(true) {
            (None, None)
        } else {
            // The picture is named like the one of a screenshot command, so the Hub finds it the same way.
            let id = alert_screenshot_id(kind, at);
            match executor.picture_at(at).and_then(|(jpeg, taken)| {
                self.upload_screenshot(&id, &jpeg)
                    .map(|()| taken)
                    .map_err(|e| e.to_string())
            }) {
                Ok(taken) => (Some(ck_protocol::screenshot_file(&id)), Some(taken)),
                Err(error) => {
                    tracing::warn!("the alert has no picture: {error}");
                    (None, None)
                }
            }
        };
        let alert = NetworkAlert {
            what: what.to_owned(),
            screenshot,
            screenshot_at,
        };
        let payload = serde_json::to_value(&alert).expect("an alert always serializes");
        let (stick, boot) = self.identity();
        queue
            .push(stick, boot, EventKind::NetworkAlert, payload, at)
            .map(|_| ())
    }
}

fn kind_of(action: &Action) -> &'static str {
    match action {
        Action::Message { .. } => "message",
        Action::LockScreen => "lock_screen",
        Action::UnlockScreen => "unlock_screen",
        Action::Shutdown => "shutdown",
        Action::Screenshot => "screenshot",
        Action::StartRecording => "start_recording",
        Action::StopRecording => "stop_recording",
        Action::SetAllowedSites { .. } => "set_allowed_sites",
        Action::ReplaceAllowedSites { .. } => "replace_allowed_sites",
        Action::ResetAllowedSites => "reset_allowed_sites",
        Action::SetIdentityRequired { .. } => "set_identity_required",
        Action::Resend { .. } => "resend",
        Action::SelfTest => "self_test",
        Action::SetContestWindow { .. } => "set_contest_window",
        Action::Note { .. } => "note",
        Action::Pause { .. } => "pause",
        Action::Resume => "resume",
        _ => "unknown",
    }
}

/// The ids still worth remembering. An unreadable file counts as empty, because refusing every
/// command for ever would be worse for the contest than the small chance of one repeat.
fn load_seen(root: &Path, now: Timestamp) -> Vec<Seen> {
    let seen: Vec<Seen> = fs::read(root.join(SEEN_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    seen.into_iter()
        .filter(|entry| entry.expires_at > now)
        .collect()
}

fn save_seen(root: &Path, seen: &[Seen]) -> Result<(), Error> {
    let path = root.join(SEEN_FILE);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| Error::Queue(e.to_string()))?;
    }
    write_atomically(
        &path,
        &serde_json::to_vec(seen).expect("the list always serializes"),
    )
}

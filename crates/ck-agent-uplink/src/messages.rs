//! The messages between the team and the organisers, and the one name the stick asks at startup.
//!
//! The history is a root-only file. The contestant's messages window talks to the agent over a local
//! socket: every request is untrusted bytes from the contestant's session, answered with the history.
//! Nothing in a request names a file or a program.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ck_protocol::{
    EventKind, IdentityRequired, PersonName, Settings, StickId, StickMessage, TeamName, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::queue::write_atomically;
use crate::{Error, Queue, Uplink};

const HISTORY_FILE: &str = "var/lib/ck/messages/history.json";
/// What was asked and what was typed (`mode`, a line break, the text). While it names the mode in force the
/// question is not asked again; a team reset removes it.
const IDENTITY_FILE: &str = "var/lib/ck/messages/identity";
/// The answer already queued while its marker is not saved yet (the same text as the marker).
const IDENTITY_PENDING_FILE: &str = "var/lib/ck/messages/identity.pending";
/// A mode set by the Hub (`set_identity_required`); it wins over the settings until the next one.
const IDENTITY_MODE_FILE: &str = "var/lib/ck/messages/identity-required";
/// Pre-migration location used before `IDENTITY_MODE_FILE` moved under the writable messages directory.
const LEGACY_IDENTITY_MODE_FILE: &str = "var/lib/ck/identity-required";
/// The newest messages kept and shown; older ones are dropped.
const KEPT: usize = 200;
/// A message is 500 characters at most; a longer request is not one.
const MAX_REQUEST: usize = 8 * 1024;
/// Messages a team may send in a minute, so a held-down key cannot fill the event queue.
const PER_MINUTE: usize = 5;

/// One history file, written by the heartbeat loop and by the socket.
static HISTORY: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sender {
    Organisers,
    Team,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Goes up by one, so the window knows which messages are new.
    pub id: u64,
    pub from: Sender,
    pub text: String,
    pub at: Timestamp,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    /// Left out to only read the history.
    message: Option<String>,
    /// The answer to the startup question, taken only while the stick asks it.
    identity: Option<String>,
    /// Prompt mode shown by `ck-identity` when submitting `identity`.
    identity_mode: Option<IdentityRequired>,
}

#[derive(Debug, Serialize)]
pub struct Answer {
    /// Why the request was not taken, in words for the contestant.
    pub error: Option<&'static str>,
    /// What the startup prompt must still ask: nothing, the contestant's name or the team name.
    pub ask_identity: IdentityRequired,
    pub messages: Vec<Entry>,
}

fn history(root: &Path) -> Vec<Entry> {
    // A damaged file counts as empty: losing the history is better than losing the next message.
    fs::read(root.join(HISTORY_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Adds a message to the history the contestant's window shows.
///
/// # Errors
/// [`Error::Queue`] when the file cannot be written.
pub fn keep_message(root: &Path, from: Sender, text: &str, at: Timestamp) -> Result<(), Error> {
    let _guard = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
    let mut entries = history(root);
    let id = entries.last().map_or(1, |entry| entry.id + 1);
    entries.push(Entry {
        id,
        from,
        text: text.to_owned(),
        at,
    });
    let surplus = entries.len().saturating_sub(KEPT);
    entries.drain(..surplus);
    let path = root.join(HISTORY_FILE);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| Error::Queue(e.to_string()))?;
    }
    write_atomically(
        &path,
        &serde_json::to_vec(&entries).expect("the history always serializes"),
    )
}

/// Answers the requests of the contestant's window.
pub struct Desk {
    root: PathBuf,
    queue: Queue,
    stick: StickId,
    boot: String,
    /// What the settings ask at boot; [`Desk::effective_identity`] reloads Hub overrides dynamically.
    default_identity: IdentityRequired,
    /// The settings, so a name typed at first boot can name the machine when the admin set no pattern.
    config: ck_protocol::StickConfig,
    /// When the messages of the last minute were taken.
    taken: VecDeque<Instant>,
}

impl Desk {
    fn effective_identity(&self) -> IdentityRequired {
        identity_required_with_default(&self.root, self.default_identity)
    }

    /// `request` is what came over the socket; `now` times the limit, `at` stamps the message.
    pub fn answer(&mut self, request: &[u8], now: Instant, at: Timestamp) -> Answer {
        let error = self.take(request, now, at).err();
        let identity = self.effective_identity();
        let _guard = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
        Answer {
            error,
            ask_identity: if self.asks(identity) {
                identity
            } else {
                IdentityRequired::None
            },
            messages: history(&self.root),
        }
    }

    fn take(&mut self, request: &[u8], now: Instant, at: Timestamp) -> Result<(), &'static str> {
        if request.len() > MAX_REQUEST {
            return Err("The message is too long.");
        }
        let request: Request =
            serde_json::from_slice(request).map_err(|_| "The request was not understood.")?;
        if let Some(text) = request.identity {
            return self.give_identity(&text, request.identity_mode, at);
        }
        let Some(text) = request.message else {
            return Ok(());
        };
        let message = StickMessage {
            text: text.replace("\r\n", "\n").trim().to_owned(),
        };
        // The protocol's rule: 1 to 500 characters, no control characters besides line breaks.
        if !message.is_valid() {
            return Err("Write 1 to 500 characters of plain text.");
        }
        self.taken
            .retain(|then| now.saturating_duration_since(*then) < Duration::from_secs(60));
        if self.taken.len() >= PER_MINUTE {
            return Err("Too many messages. Wait a minute and send it again.");
        }
        let payload = serde_json::to_value(&message).expect("a message always serializes");
        // Queued first: a message the window shows as sent is one that will reach the Hub.
        self.queue
            .push(&self.stick, &self.boot, EventKind::Message, payload, at)
            .map_err(|error| {
                tracing::warn!("a message cannot be queued: {error}");
                "The message cannot be saved. Please tell an organiser."
            })?;
        self.taken.push_back(now);
        if let Err(error) = keep_message(&self.root, Sender::Team, &message.text, at) {
            tracing::warn!("a sent message cannot be kept in the history: {error}");
        }
        Ok(())
    }

    fn mode_name(mode: IdentityRequired) -> &'static str {
        match mode {
            IdentityRequired::Name => "name",
            IdentityRequired::Team => "team",
            _ => "none",
        }
    }

    /// Whether the question is still open: a mode is set and it was not answered for that mode.
    fn asks(&self, identity: IdentityRequired) -> bool {
        if identity.is_none() {
            return false;
        }
        let saved = fs::read_to_string(self.root.join(IDENTITY_FILE)).unwrap_or_default();
        saved.lines().next() != Some(Self::mode_name(identity))
    }

    fn give_identity(
        &mut self,
        text: &str,
        expected_mode: Option<IdentityRequired>,
        at: Timestamp,
    ) -> Result<(), &'static str> {
        let identity = self.effective_identity();
        let text = text.trim().to_owned();
        if let Some(shown) = expected_mode
            && shown != identity
        {
            let saved = fs::read_to_string(self.root.join(IDENTITY_FILE)).unwrap_or_default();
            let shown_marker = format!("{}\n{text}", Self::mode_name(shown));
            if identity.is_none() && saved == shown_marker {
                return Ok(());
            }
            return Err(if identity.is_none() {
                "This computer is not asking for a name."
            } else {
                "The question changed. Check the prompt and try again."
            });
        }
        // The protocol's rule for a name: 1 to 64 characters, no control characters. Only the mode in force is taken,
        // so the window cannot choose to send the other kind.
        let (kind, payload, valid) = match identity {
            IdentityRequired::Team => (
                EventKind::Team,
                serde_json::json!({ "team": text }),
                TeamName { team: text.clone() }.is_valid() && text != Settings::default().team,
            ),
            IdentityRequired::Name => (
                EventKind::Name,
                serde_json::json!({ "name": text }),
                PersonName { name: text.clone() }.is_valid(),
            ),
            _ => return Err("This computer is not asking for a name."),
        };
        if !valid {
            return Err("Write 1 to 64 characters.");
        }
        let marker = format!("{}\n{text}", Self::mode_name(identity));
        if !self.asks(identity) {
            // The reply may have been lost: the same answer again is a success, another one is refused.
            let saved = fs::read_to_string(self.root.join(IDENTITY_FILE)).unwrap_or_default();
            return if saved == marker {
                Ok(())
            } else {
                Err("This computer already has its name.")
            };
        }
        let failed = |error: Error| {
            tracing::warn!("the name cannot be saved: {error}");
            "The name cannot be saved. Please tell an organiser."
        };
        // Queued before it is saved, and not twice. The note is written only after the event is queued, so it is proof
        // of that and stays until the marker is saved: the queue cannot tell, because the flush may have sent the
        // event and moved it away. A stop between the queueing and the note repeats the event, which is harmless.
        let pending_path = self.root.join(IDENTITY_PENDING_FILE);
        let queued = fs::read_to_string(&pending_path).is_ok_and(|note| note == marker);
        if !queued {
            self.queue
                .push(&self.stick, &self.boot, kind, payload, at)
                .map_err(failed)?;
            if let Some(folder) = pending_path.parent() {
                fs::create_dir_all(folder).map_err(|e| failed(Error::Queue(e.to_string())))?;
            }
            write_atomically(&pending_path, marker.as_bytes()).map_err(failed)?;
        }
        let path = self.root.join(IDENTITY_FILE);
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(|e| failed(Error::Queue(e.to_string())))?;
        }
        write_atomically(&path, marker.as_bytes()).map_err(failed)?;
        // Best effort: a left note only matters while the marker is missing.
        let _ = fs::remove_file(pending_path);
        if self
            .config
            .settings
            .branding
            .computer_name_pattern
            .is_empty()
            && let Err(error) = ck_agent_config::rename_machine(
                &ck_agent_config::Root::new(&self.root),
                &self.config,
            )
        {
            tracing::warn!("the typed name cannot name the machine: {error}");
        }
        Ok(())
    }
}

/// What the stick asks the contestant at startup: the Hub's last `set_identity_required`, else the settings.
#[must_use]
pub fn identity_required(root: &Path, settings: &Settings) -> IdentityRequired {
    identity_required_with_default(root, settings.identity_required)
}

fn parse_identity_mode(raw: &str) -> Option<IdentityRequired> {
    match raw.trim() {
        "name" => Some(IdentityRequired::Name),
        "team" => Some(IdentityRequired::Team),
        "none" => Some(IdentityRequired::None),
        _ => None,
    }
}

fn identity_required_with_default(root: &Path, default: IdentityRequired) -> IdentityRequired {
    for rel in [IDENTITY_MODE_FILE, LEGACY_IDENTITY_MODE_FILE] {
        if let Ok(raw) = fs::read_to_string(root.join(rel))
            && let Some(mode) = parse_identity_mode(&raw)
        {
            return mode;
        }
    }
    default
}

/// Keeps the mode the Hub chose, for the next boot.
///
/// # Errors
/// [`Error::Queue`] when the file cannot be written.
pub fn keep_identity_required(root: &Path, mode: IdentityRequired) -> Result<(), Error> {
    let path = root.join(IDENTITY_MODE_FILE);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| Error::Queue(e.to_string()))?;
    }
    write_atomically(&path, Desk::mode_name(mode).as_bytes())
}

impl Uplink {
    /// The desk that answers the contestant's window, queueing into `queue`.
    #[must_use]
    pub fn desk(&self, queue: Queue) -> Desk {
        let (stick, boot) = self.identity();
        Desk {
            root: self.root.clone(),
            queue,
            stick: stick.clone(),
            boot: boot.to_owned(),
            default_identity: self.config.settings.identity_required,
            config: self.config.clone(),
            taken: VecDeque::new(),
        }
    }
}

/// Answers on the socket at `path` from a thread of its own, one request at a time.
///
/// # Errors
/// When the socket cannot be made.
#[cfg(unix)]
pub fn serve(path: &Path, group: Option<u32>, mut desk: Desk) -> std::io::Result<()> {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    /// How long one request may take to arrive, so a stuck client does not shut the others out.
    const PATIENCE: Duration = Duration::from_secs(2);

    fn read_request(stream: &mut UnixStream) -> std::io::Result<Vec<u8>> {
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let started = Instant::now();
        let mut request = Vec::new();
        let mut buffer = [0; 1024];
        // One byte over the limit is enough to know that a request is too long.
        while request.len() <= MAX_REQUEST {
            if started.elapsed() >= PATIENCE {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..count]);
        }
        Ok(request)
    }

    // A socket left by an earlier run cannot be bound again.
    let _ = fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    // Only root and the contestant's group may connect, never other accounts; what the window may
    // ask for is all in `answer`. Without a group nobody but root can connect.
    if let Some(group) = group {
        std::os::unix::fs::chown(path, None, Some(group))?;
    }
    let mode = if group.is_some() { 0o660 } else { 0o600 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    std::thread::Builder::new().spawn(move || {
        for stream in listener.incoming() {
            let served = stream.and_then(|mut stream| {
                let request = read_request(&mut stream)?;
                let at = Timestamp::from(time::OffsetDateTime::now_utc());
                let answer = desk.answer(&request, Instant::now(), at);
                let bytes = serde_json::to_vec(&answer).expect("an answer always serializes");
                stream.write_all(&bytes)
            });
            if let Err(error) = served {
                tracing::debug!("a messages request was dropped: {error}");
                // An accept that keeps failing must not spin a whole core.
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    })?;
    Ok(())
}

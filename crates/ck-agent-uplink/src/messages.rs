//! The messages between the team and the organisers, and the team's name.
//!
//! The history is a root-only file. The contestant's messages window talks to the agent over a local
//! socket: every request is untrusted bytes from the contestant's session, answered with the history.
//! Nothing in a request names a file or a program.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ck_protocol::{EventKind, Settings, StickId, StickMessage, TeamName, Timestamp};
use serde::{Deserialize, Serialize};

use crate::queue::write_atomically;
use crate::{Error, Queue, Uplink};

const HISTORY_FILE: &str = "var/lib/ck/messages/history.json";
/// The name the team typed. While it is there the question is not asked again; a team reset removes it.
const TEAM_FILE: &str = "var/lib/ck/messages/team";
/// The contestant's own name, saved before the team file so the team file stays the "asked" marker.
const PERSON_FILE: &str = "var/lib/ck/messages/person";
/// The pair being queued and saved, so a restart between the two finishes the same pair, not a new one.
const PENDING_FILE: &str = "var/lib/ck/messages/names.pending";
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
    /// The team's name, taken only while the stick asks for it. It comes with `person`.
    team: Option<String>,
    /// The name of the contestant at this computer.
    person: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Answer {
    /// Why the request was not taken, in words for the contestant.
    pub error: Option<&'static str>,
    /// The settings name no team and none was typed yet.
    pub ask_team: bool,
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
    /// The settings carry the protocol's default team name, which means nobody named the team.
    unnamed: bool,
    /// A team name already queued whose local save failed: a retry finishes the save and queues nothing more.
    committed: Option<(String, String)>,
    /// When the messages of the last minute were taken.
    taken: VecDeque<Instant>,
}

impl Desk {
    /// `request` is what came over the socket; `now` times the limit, `at` stamps the message.
    pub fn answer(&mut self, request: &[u8], now: Instant, at: Timestamp) -> Answer {
        let error = self.take(request, now, at).err();
        let _guard = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
        Answer {
            error,
            ask_team: self.asks_for_team(),
            messages: history(&self.root),
        }
    }

    fn take(&mut self, request: &[u8], now: Instant, at: Timestamp) -> Result<(), &'static str> {
        if request.len() > MAX_REQUEST {
            return Err("The message is too long.");
        }
        let request: Request =
            serde_json::from_slice(request).map_err(|_| "The request was not understood.")?;
        if let Some(team) = request.team {
            let person = request.person.as_deref().unwrap_or_default();
            return self.name_team(&team, person, at);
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

    fn asks_for_team(&self) -> bool {
        self.unnamed && !self.root.join(TEAM_FILE).is_file()
    }

    fn name_team(&mut self, team: &str, person: &str, at: Timestamp) -> Result<(), &'static str> {
        let (team, person) = (team.trim().to_owned(), person.trim().to_owned());
        // Both names follow the protocol's rule for a name (1 to 64 characters, no control characters).
        let valid = |text: &str| {
            TeamName {
                team: text.to_owned(),
            }
            .is_valid()
        };
        if !valid(&team) || team == Settings::default().team {
            return Err("Write a team name of 1 to 64 characters.");
        }
        if !valid(&person) {
            return Err("Write your name, 1 to 64 characters.");
        }
        let path = self.root.join(TEAM_FILE);
        if !self.asks_for_team() {
            // The answer to a request whose reply was lost is asked again: the same names are still a success.
            let saved = |file: &str| fs::read_to_string(self.root.join(file)).ok();
            return if saved(TEAM_FILE).as_deref() == Some(team.as_str())
                && saved(PERSON_FILE).as_deref() == Some(person.as_str())
            {
                Ok(())
            } else {
                // Asked once: afterwards the contestant cannot take other names.
                Err("This computer already has a team name.")
            };
        }
        let failed = |error: Error| {
            tracing::warn!("the team name cannot be saved: {error}");
            "The team name cannot be saved. Please tell an organiser."
        };
        // Once chosen, the names are final even when saving fails or the agent restarts: the retry saves them,
        // whatever was typed. They are written down before the event is queued.
        let (team, person) = if let Some(names) = self.committed.clone() {
            names
        } else {
            let names = self.pending_names().unwrap_or((team, person));
            let pending = format!("{}\n{}\n", names.0, names.1);
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder).map_err(|e| failed(Error::Queue(e.to_string())))?;
            }
            write_atomically(&self.root.join(PENDING_FILE), pending.as_bytes()).map_err(failed)?;
            // `person` is a new field of the payload; a Hub that does not know it ignores it.
            let payload = serde_json::json!({ "team": names.0, "person": names.1 });
            // After a restart the event may be queued already: the same pair is not queued twice.
            let queued = self.queue.pending().is_ok_and(|events| {
                events
                    .iter()
                    .any(|(_, event)| event.kind == EventKind::Team && event.payload == payload)
            });
            if !queued {
                self.queue
                    .push(&self.stick, &self.boot, EventKind::Team, payload, at)
                    .map_err(failed)?;
            }
            self.committed = Some(names.clone());
            names
        };
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(|e| failed(Error::Queue(e.to_string())))?;
        }
        write_atomically(&self.root.join(PERSON_FILE), person.as_bytes()).map_err(failed)?;
        write_atomically(&path, team.as_bytes()).map_err(failed)?;
        // Best effort: a left file is only read again while the team file is missing.
        let _ = fs::remove_file(self.root.join(PENDING_FILE));
        self.committed = None;
        Ok(())
    }

    /// The pair a failed save or an agent restart left behind, if it is still valid.
    fn pending_names(&self) -> Option<(String, String)> {
        let text = fs::read_to_string(self.root.join(PENDING_FILE)).ok()?;
        let mut lines = text.lines();
        let (team, person) = (lines.next()?.to_owned(), lines.next()?.to_owned());
        let valid = |text: &str| {
            TeamName {
                team: text.to_owned(),
            }
            .is_valid()
        };
        (valid(&team) && valid(&person) && team != Settings::default().team)
            .then_some((team, person))
    }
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
            unnamed: self.config.settings.team.trim() == Settings::default().team,
            committed: None,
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

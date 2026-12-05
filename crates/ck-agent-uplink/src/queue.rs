//! The events waiting to be sent, kept on disk so they survive a reboot or a network drop.
//!
//! One file per event, named by a counter that only goes up, so the order of sending is the order
//! of happening even across boots. A file is written under a temporary name and renamed, so a
//! power cut never leaves half an event. The chain state (the sequence number and the hash of the
//! last event) is kept next to them, so a restarted agent carries on the same chain.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use ck_protocol::{Event, EventKind, FIRST_PREV_HASH, StickId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Error;

/// More than this many waiting events means the Hub has been out of reach for a very long time.
/// New events are refused then, so the older ones, which are the evidence, stay whole.
pub const MAX_PENDING: usize = 10_000;
/// Places in the queue that network reports and the contestant's messages may not take. Both can be
/// made at will, and would otherwise leave no room for a login or a submission late in a long outage.
const KEPT_FOR_EVIDENCE: usize = 2_000;
/// An event is a few lines of text. A bigger payload is not one.
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024;

/// Events set aside as refused or unreadable that are kept for a look; older ones are deleted.
const MAX_ASIDE: usize = 200;
/// Events the Hub has taken, kept as `.sent` on the stick: the local copy of what was reported, to
/// check the Hub's copy against. Events are at most 16 KiB, so this is at most about 320 MB.
const MAX_SENT: usize = 20_000;

const STATE_FILE: &str = "state.json";
/// Held while an event is added. Capture, the uplink and the `enqueue` command each run in their own
/// process and all call `push`, which reads the state, counts on and writes it back.
const LOCK_FILE: &str = ".lock";

#[derive(Default, Serialize, Deserialize)]
struct State {
    /// The number of the last event file; the next one gets one more.
    counter: u64,
    boot_id: String,
    last_seq: u64,
    last_hash: String,
    /// A sequence number was already left out for the reports refused since the last one taken.
    #[serde(default)]
    gap: bool,
}

pub struct Queue {
    dir: PathBuf,
}

impl Queue {
    /// Opens the queue in `dir`, creating the folder when it is not there.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(|e| queue_error("creating the queue folder", &e))?;
        Ok(Self { dir })
    }

    /// Adds an event to the end of the chain of this boot and returns it. A new boot starts a new
    /// chain at sequence 1. Refused when the queue is full or the payload is too big.
    pub fn push(
        &self,
        stick_id: &StickId,
        boot_id: &str,
        kind: EventKind,
        payload: Value,
        now: Timestamp,
    ) -> Result<Event, Error> {
        let size = serde_json::to_vec(&payload).map_or(0, |bytes| bytes.len());
        if size > MAX_PAYLOAD_BYTES {
            return Err(Error::Queue(format!(
                "the payload is {size} bytes, at most {MAX_PAYLOAD_BYTES} are allowed"
            )));
        }
        // Released when `_lock` goes out of scope, also on an early return.
        let _lock = self.lock()?;
        let room = if matches!(kind, EventKind::Network | EventKind::Message) {
            MAX_PENDING - KEPT_FOR_EVIDENCE
        } else {
            MAX_PENDING
        };
        let full = self.count_pending()? >= room;

        let mut state = self.state()?;
        if state.boot_id != boot_id {
            boot_id.clone_into(&mut state.boot_id);
            state.last_seq = 0;
            state.gap = false;
            FIRST_PREV_HASH.clone_into(&mut state.last_hash);
        }
        if full {
            // A number is left out, so the Hub sees that a report is missing. Once until the next
            // one is taken: a caller may try the same report again every few seconds.
            // Not for network reports: the proxy log's reader keeps a refused one and sends it later.
            if kind != EventKind::Network && !state.gap {
                state.last_seq += 1;
                state.gap = true;
                if let Err(error) = self.save_state(&state) {
                    tracing::warn!("the lost report cannot be noted: {error}");
                }
            }
            return Err(Error::Queue(format!(
                "{room} events are already waiting; the Hub has been unreachable for too long"
            )));
        }

        state.gap = false;
        let event = Event {
            stick_id: stick_id.clone(),
            boot_id: boot_id.to_owned(),
            seq: state.last_seq + 1,
            prev_hash: state.last_hash.clone(),
            sent_at: now,
            kind,
            payload,
        };
        state.counter += 1;
        state.last_seq = event.seq;
        state.last_hash = ck_crypto::sha256_hex(&event.canonical_bytes());

        // The state first, then the event. A crash between the two leaves a gap in the sequence,
        // which the Hub shows as a warning. The other order would reuse the counter and the
        // sequence for a different event, and one of the two would be lost without a trace.
        self.save_state(&state)?;
        write_atomically(
            &self.dir.join(event_file(state.counter)),
            &serde_json::to_vec(&event).expect("an event always serializes"),
        )?;
        Ok(event)
    }

    /// Waits for the other processes that add events to be done. Each call opens its own handle, so
    /// two `Queue` values in one process exclude each other as well.
    fn lock(&self) -> Result<File, Error> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(LOCK_FILE))
            .map_err(|e| queue_error("opening the queue lock", &e))?;
        file.lock()
            .map_err(|e| queue_error("locking the queue", &e))?;
        Ok(file)
    }

    /// How many events wait, counted by file name: the push path must not parse every file.
    fn count_pending(&self) -> Result<usize, Error> {
        let entries = fs::read_dir(&self.dir).map_err(|e| queue_error("reading the queue", &e))?;
        Ok(entries
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("event-") && name.ends_with(".json")
            })
            .count())
    }

    /// The waiting events, oldest first, each with the number of its file. A file that cannot be
    /// read is set aside as `.bad` so it does not block the ones after it.
    pub fn pending(&self) -> Result<Vec<(u64, Event)>, Error> {
        let mut found = Vec::new();
        let entries = fs::read_dir(&self.dir).map_err(|e| queue_error("reading the queue", &e))?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(counter) = name
                .strip_prefix("event-")
                .and_then(|rest| rest.strip_suffix(".json"))
                .and_then(|digits| digits.parse::<u64>().ok())
            else {
                continue;
            };
            let event = fs::read(entry.path())
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Event>(&bytes).ok());
            if let Some(event) = event {
                found.push((counter, event));
            } else {
                tracing::warn!("the queued file {name} is not an event; setting it aside");
                let _ = fs::rename(entry.path(), entry.path().with_extension("bad"));
            }
        }
        // Once per read, not once per refusal: a long backlog would scan the folder for each.
        self.prune_aside();
        found.sort_by_key(|(counter, _)| *counter);
        Ok(found)
    }

    /// Takes a sent event out of the sending order but keeps it as `.sent`, the stick's own copy.
    /// One that is already gone is fine.
    pub fn archive(&self, counter: u64) -> Result<(), Error> {
        let path = self.dir.join(event_file(counter));
        match fs::rename(&path, path.with_extension("sent")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(queue_error("keeping a sent event", &e)),
        }
    }

    /// Keeps an event the Hub refuses for good out of the sending order, next to the queue.
    pub fn set_aside(&self, counter: u64) -> Result<(), Error> {
        let path = self.dir.join(event_file(counter));
        fs::rename(&path, path.with_extension("refused"))
            .map_err(|e| queue_error("setting a refused event aside", &e))
    }

    /// Keeps the newest `MAX_ASIDE` files of the kinds that are no longer sent (`.refused`, `.bad`)
    /// and the newest `MAX_SENT` of the sent copies (`.sent`), so they cannot fill the disk. Files
    /// are named by counter, so the name order is the age.
    fn prune_aside(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut aside: Vec<PathBuf> = Vec::new();
        let mut sent: Vec<PathBuf> = Vec::new();
        for path in entries.flatten().map(|entry| entry.path()) {
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("refused" | "bad") => aside.push(path),
                Some("sent") => sent.push(path),
                _ => {}
            }
        }
        for (mut files, keep) in [(aside, MAX_ASIDE), (sent, MAX_SENT)] {
            files.sort();
            let surplus = files.len().saturating_sub(keep);
            for path in files.into_iter().take(surplus) {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn save_state(&self, state: &State) -> Result<(), Error> {
        write_atomically(
            &self.dir.join(STATE_FILE),
            &serde_json::to_vec(state).expect("the state always serializes"),
        )
    }

    fn state(&self) -> Result<State, Error> {
        match fs::read(self.dir.join(STATE_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| Error::Queue(format!("the queue state is not valid: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(queue_error("reading the queue state", &e)),
        }
    }
}

fn event_file(counter: u64) -> String {
    format!("event-{counter:012}.json")
}

fn queue_error(what: &str, error: &std::io::Error) -> Error {
    Error::Queue(format!("{what}: {error}"))
}

pub(crate) fn write_atomically(path: &Path, content: &[u8]) -> Result<(), Error> {
    let temporary = path.with_extension("tmp");
    let result = (|| -> std::io::Result<()> {
        let mut file: File = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temporary)?;
        file.write_all(content)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    result.map_err(|e| {
        let _ = fs::remove_file(&temporary);
        queue_error("writing the queue", &e)
    })
}

//! The events waiting to be sent, kept on disk so they survive a reboot or a network drop.
//!
//! One file per event, named by a counter that only goes up, so the order of sending is the order
//! of happening even across boots. A file is written under a temporary name and renamed, so a
//! power cut never leaves half an event. The chain state (the sequence number and the hash of the
//! last event) is kept next to them, so a restarted agent carries on the same chain.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use ck_protocol::{
    EVENT_SIGNATURE_DOMAIN, Event, EventHead, EventKind, FIRST_PREV_HASH, GapCause, QueueGap,
    QueueState, StickId, Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{BootSigner, Error, ReportSignature, Uplink};

/// More than this many waiting events means the Hub has been out of reach for a very long time.
/// New events are refused then, so the older ones, which are the evidence, stay whole.
pub const MAX_PENDING: usize = 10_000;
/// At most this many gap events answer one resend, so a sparse range cannot fill the queue.
const MAX_RESEND_GAPS: usize = 16;
/// Places in the queue that network reports and the contestant's messages may not take. Both can be
/// made at will, and would otherwise leave no room for a login or a submission late in a long outage.
const KEPT_FOR_EVIDENCE: usize = 2_000;
/// An event is a few lines of text. A bigger payload is not one.
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024;

/// A device report may be much bigger. The margin leaves room for the event's own fields inside the
/// Hub's limit for the whole signed body.
fn payload_limit(kind: EventKind) -> usize {
    if kind == EventKind::Devices {
        ck_protocol::MAX_DEVICES_EVENT_BYTES - 1024
    } else {
        MAX_PAYLOAD_BYTES
    }
}

/// Events set aside as refused or unreadable that are kept for a look; older ones are deleted.
const MAX_ASIDE: usize = 200;
/// Events the Hub has taken, kept as `.sent` on the stick: the local copy of what was reported, to
/// check the Hub's copy against. The limit counts events, not bytes: most are a few lines, but a
/// `devices` event can be about 159 KiB, so the total size is not bounded by this constant.
const MAX_SENT: usize = 20_000;
/// The `.sent` copies may take this part of the machine's RAM together (one part in this many), so
/// a long contest cannot fill the memory the system and the browser need.
const SENT_RAM_DIVISOR: u64 = 32;
/// Space a file takes is counted in blocks of this size.
const SENT_BLOCK: u64 = 4096;

/// The most bytes the `.sent` copies may take on a machine with `total_ram` bytes of memory.
fn sent_cap_bytes(total_ram: u64) -> u64 {
    total_ram / SENT_RAM_DIVISOR
}

/// Total memory from `/proc/meminfo`, or `None` when it cannot be read (then only `MAX_SENT` applies).
fn total_ram_bytes() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let kib: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse()
        .ok()?;
    kib.checked_mul(1024)
}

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
    #[serde(default)]
    full_since: Option<Timestamp>,
    #[serde(default)]
    pending_full_gap: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct StoredEvent {
    #[serde(flatten)]
    event: Event,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature: Option<ReportSignature>,
}

pub struct Queue {
    dir: PathBuf,
    root: Option<PathBuf>,
    /// `data_recipient` of the settings: with it, events also go to the evidence log. Without it nothing is kept.
    recipient: Option<String>,
    /// Most bytes the `.sent` copies may take, from the machine's RAM when the queue was opened.
    sent_cap: u64,
}

/// Where waiting events are kept, below the root.
pub const QUEUE_FOLDER: &str = "var/lib/ck/queue";

impl Queue {
    /// Opens the queue in `dir`, creating the folder when it is not there.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(|e| queue_error("creating the queue folder", &e))?;
        Ok(Self {
            dir,
            root: None,
            recipient: None,
            sent_cap: total_ram_bytes().map_or_else(
                || {
                    tracing::warn!(
                        "the RAM size is unknown, the sent copies are limited by count only"
                    );
                    u64::MAX
                },
                sent_cap_bytes,
            ),
        })
    }

    pub fn open_system(root: &Path) -> Result<Self, Error> {
        let mut queue = Self::open(root.join(QUEUE_FOLDER))?;
        queue.root = Some(root.to_path_buf());
        queue.recipient = fs::read(root.join("etc/ck/config.json"))
            .ok()
            .and_then(|bytes| {
                ck_agent_config::read_applied_config(&ck_agent_config::Root::new(root), &bytes)
                    .inspect_err(|error| {
                        tracing::warn!("no evidence is kept, the settings are unreadable: {error}");
                    })
                    .ok()
            })
            .and_then(|(config, _)| config.settings.data_recipient);
        Ok(queue)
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
        let event = self.push_event(stick_id, boot_id, kind, payload, now)?;
        // A failing log must never stop the event itself, which is the report the Hub chains.
        if let Err(error) = self.keep_evidence(stick_id, &event) {
            tracing::warn!("the evidence log could not be written: {error}");
        }
        Ok(event)
    }

    /// Copies the events that matter in a dispute into the evidence log (W6) and reports each line to the Hub.
    // shortcut: nothing pushes `EventKind::Pause` until W5c lands; it is logged here once it does.
    // shortcut: the command label is the ack only (id and result), not the action kind.
    fn keep_evidence(&self, stick_id: &StickId, event: &Event) -> Result<(), Error> {
        let (Some(root), Some(recipient)) = (&self.root, &self.recipient) else {
            return Ok(());
        };
        let label = match event.kind {
            EventKind::NetworkAlert => "alert",
            EventKind::CommandAck => "command",
            EventKind::SelfTest => "self_test",
            EventKind::Fallback => "fallback",
            EventKind::Pause => "pause",
            EventKind::Devices => "devices",
            _ => return Ok(()),
        };
        let item = if event.kind == EventKind::Devices {
            device_summary(event)
        } else {
            serde_json::json!({"boot_id": event.boot_id, "seq": event.seq, "payload": event.payload})
        };
        let line =
            crate::evidence::append(root, recipient, &event.boot_id, event.sent_at, label, &item)
                .map_err(|e| queue_error("writing the evidence log", &e))?;
        let picture = event
            .payload
            .get("screenshot")
            .and_then(Value::as_str)
            .and_then(|name| crate::evidence::picture_ref(root, &event.boot_id, name));
        for reference in [Some(line), picture].into_iter().flatten() {
            let payload = serde_json::to_value(reference).expect("a reference always serializes");
            self.push_event(
                stick_id,
                &event.boot_id,
                EventKind::Evidence,
                payload,
                event.sent_at,
            )?;
        }
        Ok(())
    }

    fn push_event(
        &self,
        stick_id: &StickId,
        boot_id: &str,
        kind: EventKind,
        payload: Value,
        now: Timestamp,
    ) -> Result<Event, Error> {
        let size = serde_json::to_vec(&payload).map_or(0, |bytes| bytes.len());
        let limit = payload_limit(kind);
        if size > limit {
            return Err(Error::Queue(format!(
                "the payload is {size} bytes, at most {limit} are allowed"
            )));
        }
        // Released when `_lock` goes out of scope, also on an early return.
        let _lock = self.lock()?;
        let room = if matches!(kind, EventKind::Network | EventKind::Message) {
            MAX_PENDING - KEPT_FOR_EVIDENCE
        } else {
            MAX_PENDING
        };
        let mut pending = self.count_pending()?;
        let mut state = self.state()?;
        if pending < MAX_PENDING && self.note_full_gap(stick_id, &mut state, now)? {
            pending += 1;
        }
        if pending >= room {
            let mut changed = state.full_since.is_none();
            state.full_since.get_or_insert(now);
            // A number is left out, so the Hub sees that a report is missing. Once until the next
            // one is taken: a caller may try the same report again every few seconds.
            // Not for network reports: the proxy log's reader keeps a refused one and sends it later.
            // While the queue is still full, keep an older boot's unsent notice intact.
            if kind != EventKind::Network
                && state.pending_full_gap.is_none()
                && (state.boot_id != boot_id || !state.gap)
            {
                state.start_boot(boot_id);
                state.last_seq += 1;
                state.gap = true;
                state.pending_full_gap = Some(state.last_seq);
                changed = true;
            }
            if changed {
                self.save_state(&state)?;
                if pending < MAX_PENDING {
                    self.note_full_gap(stick_id, &mut state, now)?;
                }
            }
            return Err(Error::Queue(format!(
                "{room} events are already waiting; the Hub has been unreachable for too long"
            )));
        }

        state.start_boot(boot_id);
        state.gap = false;
        if pending < MAX_PENDING - KEPT_FOR_EVIDENCE {
            state.full_since = None;
        }
        self.append(stick_id, &mut state, kind, payload, now)
    }

    fn note_full_gap(
        &self,
        stick_id: &StickId,
        state: &mut State,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let Some(seq) = state.pending_full_gap else {
            return Ok(false);
        };
        let gap = QueueGap {
            boot_id: None,
            from_seq: seq,
            to_seq: seq,
            cause: GapCause::Full,
        };
        let payload = serde_json::to_value(gap).expect("a gap always serializes");
        self.append(stick_id, state, EventKind::QueueGap, payload, now)?;
        state.pending_full_gap = None;
        self.save_state(state)?;
        Ok(true)
    }

    fn append(
        &self,
        stick_id: &StickId,
        state: &mut State,
        kind: EventKind,
        payload: Value,
        now: Timestamp,
    ) -> Result<Event, Error> {
        let event = Event {
            stick_id: stick_id.clone(),
            boot_id: state.boot_id.clone(),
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
        self.save_state(state)?;
        let signature = self
            .root
            .as_ref()
            .and_then(|root| BootSigner::load(root, stick_id, &event.boot_id))
            .map(|session| session.sign(EVENT_SIGNATURE_DOMAIN, &event.canonical_bytes()));
        Self::write_event(
            &self.dir.join(event_file(state.counter)),
            &event,
            signature.as_ref(),
        )?;
        Ok(event)
    }

    pub(crate) fn report(
        &self,
        stick_id: &StickId,
        boot_id: &str,
        now: Timestamp,
    ) -> Result<(Option<EventHead>, QueueState), Error> {
        let state = {
            let _lock = self.lock()?;
            let mut state = self.state()?;
            let mut pending = self.count_pending()?;
            if pending < MAX_PENDING && self.note_full_gap(stick_id, &mut state, now)? {
                pending += 1;
            }
            if pending < MAX_PENDING - KEPT_FOR_EVIDENCE && state.full_since.take().is_some() {
                self.save_state(&state)?;
            }
            state
        };
        // A reserved sequence has no hash. Report the last real event in this boot.
        let seq = state.last_seq - u64::from(state.pending_full_gap == Some(state.last_seq));
        let head = (state.boot_id == boot_id && seq > 0).then_some(EventHead {
            seq,
            hash: state.last_hash,
        });
        // shortcut: the lowest sequence needs a scan across boots, add an index if the outage rehearsal needs it.
        let mut pending = 0_u32;
        let mut oldest_pending_seq = None::<u64>;
        for (_, event, _) in self.waiting()? {
            pending = pending.saturating_add(1);
            oldest_pending_seq =
                Some(oldest_pending_seq.map_or(event.seq, |seq| seq.min(event.seq)));
        }
        // A failing disk call must not hide the queue state or the resend capability from the Hub.
        let disk_free_mb = match rustix::fs::statvfs(&self.dir) {
            Ok(stat) => stat.f_bfree.saturating_mul(stat.f_frsize) / (1024 * 1024),
            Err(error) => {
                tracing::warn!("checking free space failed: {error}");
                0
            }
        };
        Ok((
            head,
            QueueState {
                pending,
                oldest_pending_seq,
                disk_free_mb,
                full_since: state.full_since,
                ..QueueState::default()
            },
        ))
    }

    pub(crate) fn requeue(
        &self,
        stick_id: &StickId,
        boot_id: &str,
        range: RangeInclusive<u64>,
        require_signature: bool,
    ) -> Result<Vec<RangeInclusive<u64>>, Error> {
        self.requeue_after_scan(stick_id, boot_id, range, require_signature, || {})
    }

    /// `after_scan` runs between the scan and the moves, so a test can remove a scanned file.
    fn requeue_after_scan(
        &self,
        stick_id: &StickId,
        boot_id: &str,
        range: RangeInclusive<u64>,
        require_signature: bool,
        after_scan: impl FnOnce(),
    ) -> Result<Vec<RangeInclusive<u64>>, Error> {
        // Refuse before moving anything: the summary gaps below need room, and the Hub cannot retry this command id.
        if self.count_pending()? + MAX_RESEND_GAPS > MAX_PENDING {
            return Err(Error::Queue(
                "too many events are waiting to take a resend".to_owned(),
            ));
        }
        // Only the uplink moves archived files. Producers can keep adding new events during the scan.
        let entries = fs::read_dir(&self.dir).map_err(|e| queue_error("reading the queue", &e))?;
        let mut have = BTreeSet::new();
        let mut archived = Vec::new();
        for entry in entries {
            let path = entry
                .map_err(|e| queue_error("reading the queue", &e))?
                .path();
            let is_sent = path.extension().is_some_and(|ext| ext == "sent");
            if !(is_sent && event_counter(&path).is_some()) && pending_counter(&path).is_none() {
                continue;
            }
            let bytes =
                fs::read(&path).map_err(|e| queue_error("reading an event for resend", &e))?;
            let Ok(StoredEvent { event, signature }) = serde_json::from_slice(&bytes) else {
                continue;
            };
            // Once rotated, a pre-upgrade archive has no usable signature for an older boot.
            if require_signature && is_sent && signature.is_none() {
                continue;
            }
            if &event.stick_id == stick_id && event.boot_id == boot_id && range.contains(&event.seq)
            {
                if is_sent {
                    archived.push((path, event.seq));
                }
                have.insert(event.seq);
            }
        }
        after_scan();
        // Move after the scan so renames cannot change which files the directory iterator sees.
        for (path, seq) in archived {
            // Replays use the same ordering and upload budget without taking room from new evidence.
            match fs::rename(&path, path.with_extension("replay")) {
                Ok(()) => {}
                // The pruning of old copies removed it after the scan: it is missing, not a failure.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    have.remove(&seq);
                }
                Err(error) => {
                    return Err(queue_error(
                        "putting a sent event back in the queue",
                        &error,
                    ));
                }
            }
        }
        let mut missing = range.filter(|seq| !have.contains(seq)).peekable();
        let mut gaps = Vec::new();
        while let Some(first) = missing.next() {
            let mut last = first;
            while missing
                .peek()
                .is_some_and(|next| last.checked_add(1) == Some(*next))
            {
                last = missing.next().expect("checked above");
            }
            gaps.push(first..=last);
        }
        // A sparse range must not need thousands of gap events: the last one covers the rest.
        if gaps.len() > MAX_RESEND_GAPS {
            let end = *gaps[gaps.len() - 1].end();
            gaps.truncate(MAX_RESEND_GAPS);
            let last = gaps.last_mut().expect("the cap is not zero");
            *last = *last.start()..=end;
        }
        Ok(gaps)
    }

    /// Waits for the other processes that add events to be done. Each call opens its own handle, so
    /// two `Queue` values in one process exclude each other as well.
    pub(crate) fn lock(&self) -> Result<File, Error> {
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
        Ok(self
            .signed_pending()?
            .into_iter()
            .map(|(counter, event, _)| (counter, event))
            .collect())
    }

    pub(crate) fn signed_pending(
        &self,
    ) -> Result<Vec<(u64, Event, Option<ReportSignature>)>, Error> {
        let mut found: Vec<_> = self.waiting()?.collect();
        // Once per flush, not once per refusal: a long backlog would scan the folder for each.
        self.prune_aside();
        found.sort_by_key(|(counter, _, _)| *counter);
        Ok(found)
    }

    fn waiting(
        &self,
    ) -> Result<impl Iterator<Item = (u64, Event, Option<ReportSignature>)>, Error> {
        let entries = fs::read_dir(&self.dir).map_err(|e| queue_error("reading the queue", &e))?;
        Ok(entries.flatten().filter_map(|entry| {
            let path = entry.path();
            let counter = pending_counter(&path)?;
            let event = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<StoredEvent>(&bytes).ok());
            if let Some(stored) = event {
                Some((counter, stored.event, stored.signature))
            } else {
                tracing::warn!(file = ?entry.file_name(), "the queued file is not an event; setting it aside");
                let _ = fs::rename(&path, path.with_extension("bad"));
                None
            }
        }))
    }

    fn retained(
        &self,
    ) -> Result<impl Iterator<Item = Result<(PathBuf, StoredEvent), Error>>, Error> {
        let entries =
            fs::read_dir(&self.dir).map_err(|e| queue_error("reading event history", &e))?;
        Ok(entries.filter_map(|entry| {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(error) => return Some(Err(queue_error("reading event history", &error))),
            };
            let archived = path.extension().is_some_and(|ext| ext == "sent");
            if pending_counter(&path).is_none() && !(archived && event_counter(&path).is_some()) {
                return None;
            }
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) => return Some(Err(queue_error("reading a retained event", &error))),
            };
            Some(Ok((path, serde_json::from_slice(&bytes).ok()?)))
        }))
    }

    pub(crate) fn offline_boots(
        &self,
        uplink: &Uplink,
    ) -> Result<BTreeMap<String, (u64, PathBuf)>, Error> {
        let (stick, current_boot) = uplink.identity();
        let mut boots = BTreeMap::<String, (u64, PathBuf)>::new();
        for retained in self.retained()? {
            let (path, StoredEvent { event, signature }) = retained?;
            if &event.stick_id != stick
                || event.boot_id == current_boot
                || uplink.bound_boots.contains(&event.boot_id)
                || !ck_protocol::is_valid_boot_id(&event.boot_id)
                || signature.is_some_and(|sig| sig.secret_id != uplink.session_secret_id)
            {
                continue;
            }
            // Probe the oldest available event, without changing its sequence or payload.
            if boots
                .get(&event.boot_id)
                .is_none_or(|(seq, _)| event.seq < *seq)
            {
                boots.insert(event.boot_id, (event.seq, path));
            }
        }
        Ok(boots)
    }

    pub(crate) fn sign_before_rotation(&self, uplink: &Uplink) -> Result<(), Error> {
        let (stick, _) = uplink.identity();
        for retained in self.retained()? {
            let (path, StoredEvent { event, signature }) = retained?;
            if signature.is_none()
                && &event.stick_id == stick
                && ck_protocol::is_valid_boot_id(&event.boot_id)
            {
                let signature = uplink
                    .offline_signer(&event.boot_id)
                    .sign(EVENT_SIGNATURE_DOMAIN, &event.canonical_bytes());
                Self::write_event(&path, &event, Some(&signature))?;
            }
        }
        // Every retained signature must survive a reboot once its starting secret is replaced.
        #[cfg(unix)]
        File::open(&self.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| queue_error("committing offline event signatures", &e))?;
        Ok(())
    }

    pub(crate) fn keep_signature(
        &self,
        counter: u64,
        event: &Event,
        signature: &ReportSignature,
    ) -> Result<(), Error> {
        // Under the lock, like `finish`: a file archived meanwhile must not be recreated as pending.
        let _lock = self.lock()?;
        let path = self.dir.join(event_file(counter));
        let path = if path.exists() {
            path
        } else {
            path.with_extension("replay")
        };
        Self::write_event(&path, event, Some(signature))
    }

    fn write_event(
        path: &Path,
        event: &Event,
        signature: Option<&ReportSignature>,
    ) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Entry<'a> {
            #[serde(flatten)]
            event: &'a Event,
            #[serde(skip_serializing_if = "Option::is_none")]
            signature: Option<&'a ReportSignature>,
        }
        let bytes =
            serde_json::to_vec(&Entry { event, signature }).expect("an event always serializes");
        write_atomically(path, &bytes)
    }

    /// Takes a sent event out of the sending order but keeps it as `.sent`, the stick's own copy.
    /// One that is already gone is fine.
    pub fn archive(&self, counter: u64) -> Result<(), Error> {
        match self.finish(counter, "sent") {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(queue_error("keeping a sent event", &e)),
        }
    }

    /// Keeps an event the Hub refuses for good out of the sending order, next to the queue.
    pub fn set_aside(&self, counter: u64) -> Result<(), Error> {
        self.finish(counter, "refused")
            .map_err(|e| queue_error("setting a refused event aside", &e))
    }

    fn finish(&self, counter: u64, extension: &str) -> std::io::Result<()> {
        let _lock = self
            .lock()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let path = self.dir.join(event_file(counter));
        let target = path.with_extension(extension);
        match fs::rename(&path, &target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::rename(path.with_extension("replay"), target)
            }
            result => result,
        }
    }

    /// Keeps the newest `MAX_ASIDE` files of the kinds that are no longer sent (`.refused`, `.bad`)
    /// and the newest `MAX_SENT` of the sent copies (`.sent`), so they cannot fill the disk. Files
    /// are named by counter, so the name order is the age. The `.sent` copies also stay within
    /// `sent_cap` bytes: the oldest go first, and the newest copy is kept. Only `event-*.sent` is
    /// touched: queued (`.json`), replayed (`.replay`) and evidence files are not acknowledged by the
    /// Hub (or are not events) and are never deleted here.
    fn prune_aside(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut aside: Vec<PathBuf> = Vec::new();
        let mut sent: Vec<PathBuf> = Vec::new();
        for path in entries.flatten().map(|entry| entry.path()) {
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("refused" | "bad") => aside.push(path),
                Some("sent") if event_counter(&path).is_some() => sent.push(path),
                _ => {}
            }
        }
        for (mut files, keep) in [(aside, MAX_ASIDE), (sent.clone(), MAX_SENT)] {
            files.sort();
            let surplus = files.len().saturating_sub(keep);
            for path in files.into_iter().take(surplus) {
                let _ = fs::remove_file(path);
            }
        }
        sent.sort();
        let mut kept: Vec<(PathBuf, u64)> = sent
            .into_iter()
            .filter_map(|path| {
                // A file takes whole blocks, so a few hundred bytes still cost a block.
                let len = fs::metadata(&path).ok()?.len().div_ceil(SENT_BLOCK) * SENT_BLOCK;
                Some((path, len))
            })
            .collect();
        let mut total: u64 = kept.iter().map(|(_, len)| len).sum();
        let mut oldest = 0;
        while total > self.sent_cap && oldest + 1 < kept.len() {
            let (path, len) = std::mem::take(&mut kept[oldest]);
            if fs::remove_file(path).is_ok() {
                total -= len;
            }
            oldest += 1;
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

impl State {
    fn start_boot(&mut self, boot_id: &str) {
        if self.boot_id != boot_id {
            boot_id.clone_into(&mut self.boot_id);
            self.last_seq = 0;
            self.gap = false;
            FIRST_PREV_HASH.clone_into(&mut self.last_hash);
        }
    }
}

fn event_counter(path: &Path) -> Option<u64> {
    path.file_stem()?
        .to_str()?
        .strip_prefix("event-")?
        .parse()
        .ok()
}

fn pending_counter(path: &Path) -> Option<u64> {
    match path.extension()?.to_str()? {
        "json" | "replay" => event_counter(path),
        _ => None,
    }
}

fn event_file(counter: u64) -> String {
    format!("event-{counter:012}.json")
}

/// What the evidence log keeps of a `devices` event: the counts and the control state, not the inventory
/// (a full report can be far larger than an evidence line; the Hub's history has the inventory).
fn device_summary(event: &Event) -> Value {
    let devices = event.payload["devices"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let count = |field: &str, wanted: bool| {
        devices
            .iter()
            .filter(|d| d[field].as_bool() == Some(wanted))
            .count()
    };
    serde_json::json!({
        "boot_id": event.boot_id,
        "seq": event.seq,
        "trigger": event.payload["trigger"],
        "policy_in_force": event.payload["policy_in_force"],
        "devices": devices.len(),
        "not_allowed": count("allowed", false),
        "blocked": count("blocked", true),
        // Tells two reports with the same counts apart; the Hub's history has the devices themselves.
        "devices_sha256": serde_json::from_value::<ck_protocol::DeviceReport>(event.payload.clone())
            .ok()
            .map(|report| ck_protocol::devices_sha256(&report.devices)),
    })
}

fn queue_error(what: &str, error: &std::io::Error) -> Error {
    Error::Queue(format!("{what}: {error}"))
}

/// Writes the file whole or not at all: a temporary file, synced, then renamed over the old one.
pub fn write_atomically(path: &Path, content: &[u8]) -> Result<(), Error> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence_queue(root: &Path, recipient: Option<String>) -> Queue {
        let mut queue = Queue::open(root.join("q")).expect("queue");
        queue.root = Some(root.to_path_buf());
        queue.recipient = recipient;
        queue
    }

    #[test]
    #[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
    fn evidence_is_kept_only_with_a_recipient_and_names_the_picture() {
        let stick = StickId::parse("stick-1").expect("stick");
        let now: Timestamp = "2026-12-10T09:00:00Z".parse().expect("time");
        let alert = serde_json::json!({"what": "x", "screenshot": "screenshot-a.jpg"});
        let off = tempfile::tempdir().expect("root");
        let queue = evidence_queue(off.path(), None);
        queue
            .push(
                &stick,
                "boot-1",
                EventKind::NetworkAlert,
                alert.clone(),
                now,
            )
            .expect("push");
        assert!(!off.path().join(crate::evidence::FOLDER).exists());
        assert_eq!(queue.pending().expect("pending").len(), 1);

        let on = tempfile::tempdir().expect("root");
        let recipient = age::x25519::Identity::generate().to_public().to_string();
        crate::evidence::keep_picture(
            on.path(),
            &recipient,
            "boot-1",
            now,
            "screenshot-a.jpg",
            b"c".to_vec(),
        )
        .expect("picture");
        let queue = evidence_queue(on.path(), Some(recipient));
        queue
            .push(&stick, "boot-1", EventKind::NetworkAlert, alert, now)
            .expect("push");
        queue
            .push(
                &stick,
                "boot-1",
                EventKind::Login,
                serde_json::json!({}),
                now,
            )
            .expect("push");
        let kinds: Vec<_> = queue
            .pending()
            .expect("pending")
            .into_iter()
            .map(|(_, event)| event.kind)
            .collect();
        // The alert, the references of its log line and its picture; a login is not evidence.
        assert_eq!(
            kinds,
            [
                EventKind::NetworkAlert,
                EventKind::Evidence,
                EventKind::Evidence,
                EventKind::Login
            ]
        );
    }

    #[test]
    fn a_devices_event_is_kept_as_counts_so_a_big_inventory_fits_the_log() {
        let stick = StickId::parse("stick-1").expect("stick");
        let now: Timestamp = "2026-12-10T09:00:00Z".parse().expect("time");
        let root = tempfile::tempdir().expect("root");
        let recipient = {
            #[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
            age::x25519::Identity::generate().to_public().to_string()
        };
        let queue = evidence_queue(root.path(), Some(recipient));
        let device = |allowed, blocked| serde_json::json!({"bus": "usb", "class": "storage", "name": "n".repeat(80), "allowed": allowed, "blocked": blocked});
        let mut devices = vec![device(true, false); 100];
        devices.push(device(false, true));
        let payload =
            serde_json::json!({"trigger": "change", "policy_in_force": true, "devices": devices});
        let event = queue
            .push(&stick, "boot-1", EventKind::Devices, payload, now)
            .expect("push");
        let summary = device_summary(&event);
        assert_eq!(summary["devices"], 101);
        assert_eq!(summary["not_allowed"], 1);
        assert_eq!(summary["blocked"], 1);
        assert_eq!(summary["trigger"], "change");
        assert_eq!(summary["devices_sha256"].as_str().map(str::len), Some(64));
        assert!(summary.get("payload").is_none());
        let kinds: Vec<_> = queue
            .pending()
            .expect("pending")
            .into_iter()
            .map(|(_, event)| event.kind)
            .collect();
        assert_eq!(kinds, [EventKind::Devices, EventKind::Evidence]);
    }

    #[test]
    fn only_a_devices_event_may_carry_more_than_16_kib() {
        let dir = tempfile::tempdir().expect("queue folder");
        let queue = Queue::open(dir.path()).expect("queue");
        let stick = StickId::parse("stick-1").expect("stick");
        let now: Timestamp = "2026-12-09T09:00:00Z".parse().expect("time");
        let big = |bytes: usize| serde_json::json!({ "text": "a".repeat(bytes) });
        let push = |kind, bytes| queue.push(&stick, "boot-1", kind, big(bytes), now);
        assert!(push(EventKind::Devices, 100 * 1024).is_ok());
        assert!(push(EventKind::Devices, 160 * 1024).is_err());
        assert!(push(EventKind::Login, 100 * 1024).is_err());
    }

    #[test]
    fn the_sent_cap_is_a_part_of_the_ram() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(sent_cap_bytes(4 * gib), 4 * gib / SENT_RAM_DIVISOR);
        assert_eq!(sent_cap_bytes(0), 0);
        assert!(sent_cap_bytes(8 * gib) > sent_cap_bytes(4 * gib));
    }

    #[test]
    fn sent_copies_over_the_cap_go_oldest_first_and_other_files_stay() {
        let dir = tempfile::tempdir().expect("dir");
        let mut queue = Queue::open(dir.path()).expect("queue");
        let file = |name: &str| dir.path().join(name);
        for name in [
            "event-000000000001.sent",
            "event-000000000002.sent",
            "event-000000000003.sent",
            "event-000000000004.sent",
        ] {
            fs::write(file(name), vec![b'x'; 100]).expect("sent copy");
        }
        let others = [
            "event-000000000005.json",
            "event-000000000006.replay",
            "event-000000000007.refused",
            "state.json",
            "evidence-000000000001.log",
        ];
        for name in others {
            fs::write(file(name), vec![b'x'; 1000]).expect("other file");
        }
        queue.sent_cap = 2 * SENT_BLOCK;
        queue.prune_aside();
        assert!(!file("event-000000000001.sent").exists());
        assert!(!file("event-000000000002.sent").exists());
        assert!(file("event-000000000003.sent").exists());
        assert!(file("event-000000000004.sent").exists());
        for name in [
            "event-000000000005.json",
            "event-000000000006.replay",
            "state.json",
        ] {
            assert!(file(name).exists(), "{name} must stay");
        }
        assert!(file("evidence-000000000001.log").exists());
    }

    #[test]
    fn the_newest_sent_copy_stays_even_when_it_alone_is_over_the_cap() {
        let dir = tempfile::tempdir().expect("dir");
        let mut queue = Queue::open(dir.path()).expect("queue");
        fs::write(dir.path().join("event-000000000001.sent"), vec![b'x'; 100]).expect("old");
        fs::write(dir.path().join("event-000000000002.sent"), vec![b'x'; 100]).expect("new");
        queue.sent_cap = 10;
        queue.prune_aside();
        assert!(!dir.path().join("event-000000000001.sent").exists());
        assert!(dir.path().join("event-000000000002.sent").exists());
    }

    #[test]
    fn archived_events_without_a_boot_signature_report_a_gap_after_rotation() {
        let dir = tempfile::tempdir().expect("queue folder");
        let queue = Queue::open(dir.path()).expect("queue");
        let stick = StickId::parse("stick-1").expect("stick");
        let now = "2026-12-09T09:00:00Z".parse().expect("time");
        queue
            .push(
                &stick,
                "old-boot",
                EventKind::Login,
                serde_json::json!({}),
                now,
            )
            .expect("legacy event");
        queue.archive(1).expect("sent with the legacy token");
        let missing = queue
            .requeue(&stick, "old-boot", 1..=1, true)
            .expect("resend");
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0], 1..=1);
        assert!(dir.path().join("event-000000000001.sent").exists());
    }

    #[test]
    fn an_archive_pruned_after_the_scan_counts_as_missing_not_as_a_failure() {
        let dir = tempfile::tempdir().expect("dir");
        let queue = Queue::open(dir.path()).expect("queue");
        let stick = StickId::parse("stick-1").expect("stick");
        let now: Timestamp = "2026-12-09T09:00:00Z".parse().expect("time");
        for n in 0..2 {
            queue
                .push(
                    &stick,
                    "boot-1",
                    EventKind::Login,
                    serde_json::json!({ "n": n }),
                    now,
                )
                .expect("push");
            queue.archive(n + 1).expect("archive");
        }
        let gaps = queue
            .requeue_after_scan(&stick, "boot-1", 1..=2, false, || {
                fs::remove_file(dir.path().join("event-000000000002.sent")).expect("prune");
            })
            .expect("a pruned archive is not a failure");
        assert_eq!(gaps.len(), 1);
        assert_eq!((*gaps[0].start(), *gaps[0].end()), (2, 2));
        assert!(dir.path().join("event-000000000001.replay").exists());
    }
}

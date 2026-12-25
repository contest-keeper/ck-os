//! Uploads completed clips separately from heartbeats.

use std::fs::{self, DirEntry, File};
use std::io::{self, BufRead, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use ck_protocol::{STICK_HEADER, UPLOAD_START_SIGNATURE_DOMAIN, UploadMode, screenshot_file};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use time::{OffsetDateTime, PrimitiveDateTime};
use ureq::http::{Method, Request};

use crate::{BootSigner, MAX_ANSWER_BYTES, Uplink};

const FOLDER: &str = "var/lib/ck/recordings";
const READY: &str = "upload-ready";
const UPLOADED: &str = "uploaded";
const PATH: &str = "/api/v1/recordings";
const CHUNK_LIMIT: u32 = 4 * 1024 * 1024;
const FILE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// What one pass sends at most. In bytes, so many small pictures do not use it up like a few videos.
const BYTES_PER_PASS: u64 = 32 * 1024 * 1024;
/// A snapshot every 10 s must drain well within an hour or so after a contest, without all sticks
/// of a venue flooding the Hub at once.
const FILES_PER_PASS: usize = 40;
/// No new file is started after this long: `ck-recording-upload.service` is stopped after 180 s.
const PASS_TIME: Duration = Duration::from_secs(60);
/// A refused file is hashed and asked about again only after this long.
const REFUSED_WAIT: Duration = Duration::from_secs(3600);
/// How often the current boot's active evidence log is snapshotted and uploaded when it has grown.
const ACTIVE_EVIDENCE_INTERVAL: Duration = Duration::from_mins(15);
const BYTES_PER_SECOND: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
/// A chunk is up to 4 MiB; a slow venue link needs longer than the small requests do.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(90);
/// A screenshot is uploaded between two heartbeats, which wait for it: one JPEG fits in one chunk,
/// and a link too slow for that fails the command.
const SCREENSHOT_CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
const SCREENSHOT_BYTES: u64 = 2 * CHUNK_LIMIT as u64;

#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    #[error("The recordings folder could not be read or updated: {0}")]
    Storage(#[from] io::Error),
    #[error("The Hub did not accept the recording request: HTTP {0}")]
    Rejected(u16),
    #[error("The recording request could not be sent to the Hub.")]
    Connection,
    #[error("The Hub returned invalid recording progress.")]
    Reply,
    #[error("The picture is too large to upload at once.")]
    TooLarge,
    #[error("The settings name no recipient, so the picture is not sent in the clear.")]
    NoRecipient,
    #[error("The picture could not be encrypted: {0}")]
    Encrypt(#[source] io::Error),
    #[error("The enrolment status of the stick could not be checked: {0}")]
    Enrolment(#[source] crate::Error),
    #[error("The stick has not completed enrolment yet.")]
    EnrolmentPending,
    #[error("The uplink has not prepared this boot's signing key yet.")]
    SessionPending,
}

#[derive(Serialize)]
struct Start<'a> {
    file: &'a str,
    kind: &'a str,
    size: u64,
    sha256: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_s: Option<u64>,
}

#[derive(Deserialize)]
struct Progress {
    id: String,
    chunk_size: u32,
    next_chunk: u32,
    complete: bool,
}

#[derive(Deserialize)]
struct NextChunk {
    next_chunk: u32,
}

#[derive(Deserialize)]
struct Complete {
    complete: bool,
}

/// Streams a nonempty clip or picture to the recipient from the stick's settings.
#[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
pub fn encrypt_recording(
    recipient: &str,
    mut input: impl BufRead,
    output: impl Write,
) -> io::Result<()> {
    let recipient = recipient
        .parse::<age::x25519::Recipient>()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    // ffmpeg may fail before producing any footage. Do not publish an authenticated empty clip.
    if input.fill_buf()?.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "no footage was captured",
        ));
    }
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(io::Error::other)?;
    let mut output = encryptor.wrap_output(output)?;
    io::copy(&mut input, &mut output)?;
    output.finish()?.flush()
}

impl Uplink {
    pub(crate) fn pending_recordings(&self) -> io::Result<usize> {
        let folder = self
            .root
            .join(FOLDER)
            .join(READY)
            .join(self.config.stick_id.as_str());
        closed_files(&folder).map(|files| files.len())
    }

    /// Sends the picture of one screenshot command as a recording. The organizer asked for it now,
    /// so the recording upload setting does not apply.
    pub fn upload_screenshot(&self, command_id: &str, jpeg: &[u8]) -> Result<(), RecordingError> {
        if self
            .enrolment_pending()
            .map_err(RecordingError::Enrolment)?
        {
            return Err(RecordingError::EnrolmentPending);
        }
        let mut ciphertext = Vec::new();
        let name = screenshot_file(command_id);
        // Fail closed: a picture never leaves the stick unencrypted, whatever the settings lost.
        let Some(recipient) = &self.config.settings.data_recipient else {
            return Err(RecordingError::NoRecipient);
        };
        let bytes = {
            encrypt_recording(recipient, jpeg, &mut ciphertext).map_err(RecordingError::Encrypt)?;
            // Kept before the upload: a stick that never reaches the Hub still holds its pictures.
            let at = ck_protocol::Timestamp::from(OffsetDateTime::now_utc());
            match crate::evidence::keep_picture(
                &self.root,
                recipient,
                &self.boot_id,
                at,
                &name,
                std::mem::take(&mut ciphertext),
            ) {
                Ok(kept) => ciphertext = kept,
                Err(error) => {
                    tracing::warn!("the picture could not be kept as evidence: {error}");
                    // The bytes were moved out: encrypt again for the upload.
                    encrypt_recording(recipient, jpeg, &mut ciphertext)
                        .map_err(RecordingError::Encrypt)?;
                }
            }
            ciphertext.as_slice()
        };
        let url = self.address(PATH).ok_or(RecordingError::Connection)?;
        let sha256 = ck_crypto::sha256_hex(bytes);
        let start = Start {
            file: &name,
            kind: "snapshot",
            size: bytes.len() as u64,
            sha256: &sha256,
            duration_s: None,
        };
        let mut hub = RecordingHub::new(self, url);
        hub.chunk_timeout = SCREENSHOT_CHUNK_TIMEOUT;
        let mut budget = SCREENSHOT_BYTES;
        if hub.upload(&mut Cursor::new(bytes), &start, &mut budget)? {
            Ok(())
        } else {
            Err(RecordingError::TooLarge)
        }
    }

    /// Uploads the evidence logs of earlier boots (each once, with a `.sent` marker beside it; the
    /// log itself stays on the stick) and periodically snapshots and uploads the current boot's
    /// active log whenever new complete lines have been appended.
    pub fn upload_evidence(&self) -> Result<usize, RecordingError> {
        let Some(url) = self.address(PATH) else {
            return Ok(0);
        };
        if self
            .enrolment_pending()
            .map_err(RecordingError::Enrolment)?
        {
            return Ok(0);
        }
        let hub = RecordingHub::new(self, url);
        let mut budget = BYTES_PER_PASS;
        let mut sent = 0;
        let active_name = format!("{}.log", self.boot_id);
        for path in crate::evidence::logs(&self.root)? {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(RecordingError::Reply)?;
            if path.with_extension("log.sent").exists() {
                continue;
            }
            let marker = refusal_marker(&path);
            if refused_lately(&marker) {
                continue;
            }
            let partial = partial_marker(&path);
            if name == active_name {
                match upload_active_evidence(&hub, &path, name, &marker, &partial, &mut budget)? {
                    Some(true) => sent += 1,
                    Some(false) => {}
                    None => break,
                }
                continue;
            }
            let mut file = File::open(&path)?;
            let size = file.metadata()?.len();
            if size == 0 || size > FILE_LIMIT {
                tracing::warn!("the evidence log {name} cannot be uploaded: {size} bytes");
                continue;
            }
            let sha256 = file_hash(&mut file, size)?;
            let start = Start {
                file: name,
                kind: "log",
                size,
                sha256: &sha256,
                duration_s: None,
            };
            match hub.upload(&mut file, &start, &mut budget) {
                Ok(true) => {}
                Ok(false) => break,
                // About this log only: ask again after an hour, and go on with the next.
                Err(RecordingError::Rejected(400 | 409)) => {
                    tracing::warn!(
                        "the Hub refuses the evidence log {name}, going on with the next"
                    );
                    File::create(&marker)?;
                    continue;
                }
                Err(error) => return Err(error),
            }
            let _ = fs::remove_file(&marker);
            let _ = fs::remove_file(&partial);
            File::create(path.with_extension("log.sent"))?;
            sent += 1;
        }
        Ok(sent)
    }

    fn upload_due(&self) -> bool {
        let settings = &self.config.settings;
        match settings.recording.upload {
            UploadMode::DuringContest => true,
            UploadMode::AfterContest => match (self.contest_window(), settings.contest.end) {
                (Some(window), _) => OffsetDateTime::now_utc() >= window.end.as_offset_date_time(),
                // Settings made before the contest window hold only the end in the venue's time.
                (None, Some(end)) => OffsetDateTime::now_local().is_ok_and(|now| {
                    PrimitiveDateTime::new(now.date(), now.time()) >= end.as_primitive()
                }),
                (None, None) => false,
            },
            _ => false,
        }
    }

    /// Uploads a bounded batch of closed clips. The caller can run another pass after a failure.
    pub fn upload_recordings(&self) -> Result<usize, RecordingError> {
        let settings = &self.config.settings;
        let folder = self.root.join(FOLDER);
        if let Some(days) = settings
            .retention_days
            .map(u32::from)
            .or(settings.recording.retention_days)
        {
            prune_expired(&folder, days, SystemTime::now())?;
        }
        // Freeing space is best effort: a file that cannot be removed must not stop the uploads that free more.
        if let Err(error) = make_room(&folder, || free_bytes(&folder)) {
            tracing::warn!("old confirmed recordings could not be removed: {error}");
        }
        if self
            .enrolment_pending()
            .map_err(RecordingError::Enrolment)?
        {
            return Ok(0);
        }
        let Some(url) = self.address(PATH) else {
            return Ok(0);
        };
        if !self.upload_due() {
            return Ok(0);
        }
        let stick = self.config.stick_id.as_str();
        let pending = folder.join(READY).join(stick);
        let uploaded = folder.join(UPLOADED).join(stick);
        let hub = RecordingHub::new(self, url);
        let mut budget = BYTES_PER_PASS;
        let mut sent = 0;
        let mut refused = None;
        let mut refusals = 0;
        let started = Instant::now();
        for path in closed_files(&pending)? {
            if sent + refusals == FILES_PER_PASS || budget == 0 || started.elapsed() >= PASS_TIME {
                break;
            }
            let marker = refusal_marker(&path);
            if refused_lately(&marker) {
                continue;
            }
            // A file that cannot be read must not stop the ones after it.
            let opened = File::open(&path).and_then(|file| Ok((file.metadata()?.len(), file)));
            let (size, mut file) = match opened {
                Ok(found) => found,
                Err(error) => {
                    tracing::warn!("a recording cannot be read, skipping it: {error}");
                    continue;
                }
            };
            if size == 0 || size > FILE_LIMIT {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(RecordingError::Reply)?;
            let Some(kind) = recording_kind(&path) else {
                continue;
            };
            let sha256 = match file_hash(&mut file, size) {
                Ok(sha256) => sha256,
                Err(error) => {
                    tracing::warn!("a recording cannot be hashed, skipping it: {error}");
                    continue;
                }
            };
            let duration_s = video_seconds(name, &file);
            let start = Start {
                file: upload_name(name),
                kind,
                size,
                sha256: &sha256,
                duration_s,
            };
            match hub.upload(&mut file, &start, &mut budget) {
                Ok(true) => {}
                Ok(false) => break,
                // About this file only (a picture that is not one, a name already used): it stays queued, and
                // must not stop the files after it. Anything else is about the Hub or the stick, so the pass ends.
                Err(error @ RecordingError::Rejected(400 | 409)) => {
                    tracing::warn!("the Hub refuses a recording, going on with the next: {error}");
                    refused = Some(error);
                    refusals += 1;
                    if let Err(error) = File::create(&marker) {
                        tracing::warn!("the refusal cannot be noted: {error}");
                    }
                    continue;
                }
                Err(error) => return Err(error),
            }
            // Keep the verified local copy, but out of the upload queue.
            drop(file);
            fs::create_dir_all(&uploaded)?;
            let destination = free_name(&uploaded, name)?;
            fs::rename(path.as_path(), destination)?;
            let _ = fs::remove_file(marker);
            sent += 1;
        }
        match refused {
            Some(error) if sent == 0 => Err(error),
            _ => Ok(sent),
        }
    }
}

/// A recording the Hub already confirmed keeps its name; a later one with the same name gets a
/// number, so one clash never stops the files after it from being uploaded.
fn free_name(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let first = folder.join(name);
    if !first.try_exists()? {
        return Ok(first);
    }
    let path = Path::new(upload_name(name));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let suffix = &name[stem.len()..];
    for number in 1_u32.. {
        let candidate = folder.join(format!("{stem}-{number}{suffix}"));
        if !candidate.try_exists()? {
            return Ok(candidate);
        }
    }
    unreachable!("a free number is always found")
}

/// Snapshots and uploads the active boot's evidence log when the throttle interval has elapsed and
/// new complete lines exist. Returns `Ok(Some(true))` if uploaded, `Ok(Some(false))` if skipped or
/// refused (with backoff marker), or `Ok(None)` if this pass ran out of budget.
fn upload_active_evidence(
    hub: &RecordingHub<'_>,
    path: &Path,
    name: &str,
    marker: &Path,
    partial: &Path,
    budget: &mut u64,
) -> Result<Option<bool>, RecordingError> {
    let previous = read_partial(partial);
    if let Some((_, _, at)) = &previous
        && at.elapsed().is_ok_and(|age| age < ACTIVE_EVIDENCE_INTERVAL)
    {
        return Ok(Some(false));
    }
    let snap = snapshot_path(path);
    let size = crate::evidence::snapshot_to(path, &snap)?;
    if size == 0 || size > FILE_LIMIT {
        let _ = fs::remove_file(&snap);
        if size > FILE_LIMIT {
            tracing::warn!("the evidence log {name} cannot be uploaded: {size} bytes");
        }
        return Ok(Some(false));
    }
    let mut file = File::open(&snap)?;
    let sha256 = file_hash(&mut file, size)?;
    if previous
        .as_ref()
        .is_some_and(|(last_size, last_sha, _)| *last_size == size && *last_sha == sha256)
    {
        let _ = fs::remove_file(&snap);
        return Ok(Some(false));
    }
    let start = Start {
        file: name,
        kind: "log",
        size,
        sha256: &sha256,
        duration_s: None,
    };
    let outcome = hub.upload(&mut file, &start, budget);
    drop(file);
    let _ = fs::remove_file(&snap);
    match outcome {
        Ok(true) => {
            let _ = fs::remove_file(marker);
            fs::write(partial, format!("{size}\n{sha256}\n"))?;
            Ok(Some(true))
        }
        Ok(false) => Ok(None),
        // An older Hub that rejects log updates (409) or refuses this file (400):
        // back off for an hour without touching the active log or stopping other logs.
        Err(RecordingError::Rejected(400 | 409)) => {
            tracing::warn!("the Hub refuses the active evidence log {name}, will retry later");
            File::create(marker)?;
            Ok(Some(false))
        }
        Err(error) => Err(error),
    }
}

/// Hidden temporary snapshot copy of the active evidence log, removed after the upload attempt.
fn snapshot_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.snap"))
}

/// Hidden file beside the active evidence log recording the last uploaded snapshot's size and
/// SHA-256; its mtime throttles periodic uploads to [`ACTIVE_EVIDENCE_INTERVAL`].
fn partial_marker(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.partial"))
}

fn read_partial(marker: &Path) -> Option<(u64, String, SystemTime)> {
    let modified = fs::metadata(marker).ok()?.modified().ok()?;
    let text = fs::read_to_string(marker).ok()?;
    let mut lines = text.lines();
    let size = lines.next()?.parse::<u64>().ok()?;
    let sha256 = lines.next()?.to_owned();
    Some((size, sha256, modified))
}

/// An empty hidden file beside a refused recording; its age says when to ask again.
fn refusal_marker(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.refused"))
}

fn refused_lately(marker: &Path) -> bool {
    fs::metadata(marker)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < REFUSED_WAIT))
}

fn entries(directory: &Path) -> io::Result<Vec<DirEntry>> {
    match fs::read_dir(directory) {
        Ok(entries) => entries.collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn closed_files(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in entries(directory)? {
        let path = entry.path();
        if entry.file_type()?.is_file() && recording_kind(&path).is_some() {
            files.push(path);
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn recording_kind(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    if name.len() > 128
        || name.starts_with('.')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    match Path::new(upload_name(name)).extension()?.to_str()? {
        "mkv" => Some("video"),
        "jpg" => Some("snapshot"),
        _ => None,
    }
}

/// The Hub identifies a recording by its media extension and recognizes age by its header.
fn upload_name(name: &str) -> &str {
    name.strip_suffix(".age").unwrap_or(name)
}

/// How long a video is: from the local start time in its name (`screen-YYYYmmdd-HHMMSS-...`, set by
/// ck-recorder) to its last write.
fn video_seconds(name: &str, file: &File) -> Option<u64> {
    let end = OffsetDateTime::from(file.metadata().ok()?.modified().ok()?);
    let offset = time::UtcOffset::local_offset_at(end).ok()?;
    seconds_since_name(name, end.to_offset(offset))
}

fn seconds_since_name(name: &str, end: OffsetDateTime) -> Option<u64> {
    let stamp = name.strip_prefix("screen-")?;
    let number = |from: usize, to: usize| stamp.get(from..to)?.parse::<u16>().ok();
    let small = |from: usize, to: usize| u8::try_from(number(from, to)?).ok();
    let date = time::Date::from_calendar_date(
        i32::from(number(0, 4)?),
        time::Month::try_from(small(4, 6)?).ok()?,
        small(6, 8)?,
    )
    .ok()?;
    let clock = time::Time::from_hms(small(9, 11)?, small(11, 13)?, small(13, 15)?).ok()?;
    let seconds = (PrimitiveDateTime::new(end.date(), end.time())
        - PrimitiveDateTime::new(date, clock))
    .whole_seconds();
    // A clock set while recording gives nonsense; a file is at most one segment long.
    u64::try_from(seconds).ok().filter(|s| *s <= 15 * 60)
}

/// The recorder stops below this much free space (`MIN_FREE_MB` in ck-recorder).
const RECORDER_MIN_FREE: u64 = 1500 * 1024 * 1024;

/// The per-stick folders of one queue (`upload-ready` or `uploaded`).
fn stick_folders(folder: &Path, queue: &str) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in entries(&folder.join(queue))? {
        if entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Free space as the recorder counts it: blocks reserved for root included.
fn free_bytes(folder: &Path) -> io::Result<u64> {
    let stat = rustix::fs::statvfs(folder)?;
    Ok(stat.f_bfree.saturating_mul(stat.f_frsize))
}

/// Below the recorder's minimum, removes confirmed recordings, oldest first, until it is met. A recording
/// the Hub has not confirmed is never removed, whatever the disk says.
fn make_room(folder: &Path, mut free: impl FnMut() -> io::Result<u64>) -> io::Result<()> {
    if free()? >= RECORDER_MIN_FREE {
        return Ok(());
    }
    let mut confirmed = Vec::new();
    for directory in stick_folders(folder, UPLOADED)? {
        for path in closed_files(&directory)? {
            if let Ok(modified) = fs::metadata(&path).and_then(|meta| meta.modified()) {
                confirmed.push((modified, path));
            }
        }
    }
    confirmed.sort();
    for (_, path) in confirmed {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        if free()? >= RECORDER_MIN_FREE {
            break;
        }
    }
    Ok(())
}

fn prune_expired(folder: &Path, days: u32, now: SystemTime) -> io::Result<()> {
    // Files in `upload-ready` wait for the Hub: age alone never removes them.
    let mut directories = vec![folder.to_path_buf(), folder.join("snapshots")];
    directories.extend(stick_folders(folder, UPLOADED)?);
    let maximum_age = Duration::from_secs(u64::from(days) * 86_400);
    for directory in directories {
        for path in closed_files(&directory)? {
            let Ok(modified) = fs::metadata(&path).and_then(|meta| meta.modified()) else {
                continue;
            };
            if now
                .duration_since(modified)
                .is_ok_and(|age| age >= maximum_age)
            {
                let _ = fs::remove_file(refusal_marker(&path));
                match fs::remove_file(&path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                    Ok(()) => {
                        tracing::info!(file = ?path, days, "removed a recording past its retention");
                    }
                    Err(_) => {}
                }
            }
        }
    }
    Ok(())
}

fn file_hash(file: &mut File, size: u64) -> io::Result<String> {
    let (digest, read) = ck_agent_config::sha256_hex_reader(&[], &mut file.take(size + 1))?;
    if read != size {
        return Err(io::Error::other("the closed recording changed size"));
    }
    Ok(digest)
}

struct RecordingHub<'a> {
    stick: &'a Uplink,
    base: String,
    agent: ureq::Agent,
    chunk_timeout: Duration,
}

impl<'a> RecordingHub<'a> {
    fn new(stick: &'a Uplink, base: String) -> Self {
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(TIMEOUT))
            .build()
            .into();
        Self {
            stick,
            base,
            agent,
            chunk_timeout: CHUNK_TIMEOUT,
        }
    }

    fn upload(
        &self,
        file: &mut (impl Read + Seek),
        start: &Start<'_>,
        remaining: &mut u64,
    ) -> Result<bool, RecordingError> {
        let body = serde_json::to_vec(start).map_err(|_| RecordingError::Reply)?;
        let begun: Progress = self.call(Method::POST, "", &body, &body, None)?;
        let total = validate(&begun, start.size)?;
        if begun.complete {
            return Ok(true);
        }
        let suffix = format!("/{}", begun.id);
        let mut next = begun.next_chunk;
        if next > 0 {
            let signed = format!("ck-recording-status\n{}", begun.id);
            let status: Progress = self.call(Method::GET, &suffix, &[], signed.as_bytes(), None)?;
            validate(&status, start.size)?;
            if status.id != begun.id || status.chunk_size != begun.chunk_size {
                return Err(RecordingError::Reply);
            }
            if status.complete {
                return Ok(true);
            }
            next = status.next_chunk;
        }
        let chunk_size = u64::from(begun.chunk_size);
        let mut buffer = vec![0; usize::try_from(chunk_size).map_err(|_| RecordingError::Reply)?];
        while next < total && *remaining > 0 {
            let offset = u64::from(next) * chunk_size;
            let length = (start.size - offset).min(chunk_size);
            let bytes =
                &mut buffer[..usize::try_from(length).map_err(|_| RecordingError::Reply)?];
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(bytes)?;
            let digest = ck_crypto::sha256_hex(bytes);
            let signed = format!("ck-recording-chunk\n{}\n{next}\n{digest}", begun.id);
            let started = Instant::now();
            let reply: NextChunk = self.call(
                Method::PUT,
                &format!("{suffix}/chunks/{next}"),
                bytes,
                signed.as_bytes(),
                Some(&digest),
            )?;
            if reply.next_chunk <= next || reply.next_chunk > total {
                return Err(RecordingError::Reply);
            }
            *remaining = remaining.saturating_sub(length);
            next = reply.next_chunk;
            let interval = Duration::from_nanos(length * 1_000_000_000 / BYTES_PER_SECOND);
            std::thread::sleep(interval.saturating_sub(started.elapsed()));
        }
        if next < total {
            return Ok(false);
        }
        let signed = format!("ck-recording-complete\n{}", begun.id);
        let reply: Complete = self.call(
            Method::POST,
            &format!("{suffix}/complete"),
            &[],
            signed.as_bytes(),
            None,
        )?;
        if !reply.complete {
            return Err(RecordingError::Reply);
        }
        Ok(true)
    }

    fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        suffix: &str,
        body: &[u8],
        signed: &[u8],
        chunk: Option<&str>,
    ) -> Result<T, RecordingError> {
        let _rotation = self
            .stick
            .lock_upload()
            .map_err(|_| RecordingError::SessionPending)?;
        let (stick, boot) = self.stick.identity();
        let session = BootSigner::load(&self.stick.root, stick, boot)
            .filter(|signer| signer.matches_config(&self.stick.settings_sha256));
        // Only the start (no path suffix) has a tag; the Hub verifies status, chunk and complete untagged.
        let domain: &[u8] = if suffix.is_empty() {
            UPLOAD_START_SIGNATURE_DOMAIN
        } else {
            b""
        };
        let auth = session.as_ref().map(|session| session.sign(domain, signed));
        // A rotating stick never uses its next credential as an upload key.
        if self.stick.must_wait_for_session(auth.is_some()) {
            return Err(RecordingError::SessionPending);
        }
        let builder = Request::builder()
            .method(method)
            .uri(format!("{}{suffix}", self.base))
            .header(STICK_HEADER, stick.as_str());
        let mut builder = self.stick.report_headers(builder, signed, auth.as_ref());
        if let Some(chunk) = chunk {
            builder = builder
                .header("x-ck-chunk-sha256", chunk)
                .header("content-type", "application/octet-stream");
        } else if !body.is_empty() {
            builder = builder.header("content-type", "application/json");
        }
        let request = builder.body(body).map_err(|_| RecordingError::Connection)?;
        let timeout = if chunk.is_some() {
            self.chunk_timeout
        } else {
            TIMEOUT
        };
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(timeout))
            .build();
        let mut response = self.agent.run(request).map_err(|error| match error {
            ureq::Error::StatusCode(status) => RecordingError::Rejected(status),
            _ => RecordingError::Connection,
        })?;
        if !response.status().is_success() {
            return Err(RecordingError::Rejected(response.status().as_u16()));
        }
        let answer = response
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER_BYTES)
            .read_to_vec()
            .map_err(|_| RecordingError::Reply)?;
        serde_json::from_slice(&answer).map_err(|_| RecordingError::Reply)
    }
}

fn validate(status: &Progress, size: u64) -> Result<u32, RecordingError> {
    if status.id.len() != 32
        || !status
            .id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        || !(1..=CHUNK_LIMIT).contains(&status.chunk_size)
    {
        return Err(RecordingError::Reply);
    }
    let total = u32::try_from(size.div_ceil(u64::from(status.chunk_size)))
        .map_err(|_| RecordingError::Reply)?;
    if status.next_chunk > total || (status.complete && status.next_chunk != total) {
        return Err(RecordingError::Reply);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
    fn interrupted_recording_stream_has_no_plaintext_and_cannot_be_decrypted_as_complete() {
        let identity = age::x25519::Identity::generate();
        let recipient = identity.to_public().to_string();
        let marker = b"generated footage";
        let footage = marker.repeat(10_000);
        let input = footage.as_slice().chain(BrokenPipe);
        let mut ciphertext = Vec::new();
        let error = encrypt_recording(&recipient, io::BufReader::new(input), &mut ciphertext)
            .expect_err("the interruption propagates");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(ciphertext.starts_with(b"age-encryption.org/v1\n"));
        assert!(
            !ciphertext
                .windows(marker.len())
                .any(|bytes| bytes == marker)
        );
        assert!(age::decrypt(&identity, &ciphertext).is_err());
    }

    struct BrokenPipe;

    impl Read for BrokenPipe {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    #[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
    fn empty_footage_and_invalid_recipients_leave_no_output() {
        let mut output = Vec::new();
        let recipient = age::x25519::Identity::generate().to_public().to_string();
        let empty = encrypt_recording(&recipient, &[][..], &mut output).expect_err("empty footage");
        assert_eq!(empty.kind(), io::ErrorKind::UnexpectedEof);
        let invalid = encrypt_recording("age1broken", &b"plain footage"[..], &mut output)
            .expect_err("invalid recipient");
        assert_eq!(invalid.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(output.as_slice(), b"");
    }

    fn old_file(path: &Path, age_days: u64) {
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::write(path, b"x").expect("file");
        let at = SystemTime::now() - Duration::from_secs(age_days * 86_400);
        File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(at))
            .expect("age");
    }

    #[test]
    fn age_removes_a_confirmed_recording_but_never_one_the_hub_has_not_confirmed() {
        let dir = tempfile::tempdir().expect("dir");
        let waiting = dir.path().join("upload-ready/s1/screen-1.mkv");
        let done = dir.path().join("uploaded/s1/screen-0.mkv");
        old_file(&waiting, 400);
        old_file(&done, 400);
        prune_expired(dir.path(), 30, SystemTime::now()).expect("prune");
        assert!(waiting.exists());
        assert!(!done.exists());
    }

    #[test]
    fn a_full_disk_removes_the_oldest_confirmed_first_and_spares_the_unconfirmed() {
        let dir = tempfile::tempdir().expect("dir");
        let waiting = dir.path().join("upload-ready/s1/screen-1.mkv");
        let oldest = dir.path().join("uploaded/s1/screen-a.mkv");
        let newer = dir.path().join("uploaded/s1/screen-b.mkv");
        old_file(&waiting, 900);
        old_file(&oldest, 20);
        old_file(&newer, 10);
        // Enough space returns after the first removal.
        let free = || {
            let gone = !oldest.exists();
            Ok(if gone { RECORDER_MIN_FREE } else { 0 })
        };
        make_room(dir.path(), free).expect("room");
        assert!(!oldest.exists());
        assert!(newer.exists());
        assert!(waiting.exists());

        // Nothing confirmed is left to remove: the waiting recording still stays.
        fs::remove_file(&newer).expect("remove");
        make_room(dir.path(), || Ok(0)).expect("room");
        assert!(waiting.exists());
    }

    #[test]
    fn a_videos_length_comes_from_its_name_and_a_clock_jump_gives_none() {
        let at = |minute| {
            let date = time::Date::from_calendar_date(2026, time::Month::November, 30).unwrap();
            let clock = time::Time::from_hms(16, minute, 5).unwrap();
            PrimitiveDateTime::new(date, clock).assume_utc()
        };
        let name = "screen-20261130-161000-847896044.mkv";
        assert_eq!(seconds_since_name(name, at(20)), Some(605));
        assert_eq!(seconds_since_name(name, at(9)), None);
        assert_eq!(seconds_since_name(name, at(59)), None);
        assert_eq!(seconds_since_name("screen-x.mkv", at(20)), None);
    }
}

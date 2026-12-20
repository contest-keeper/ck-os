//! Sends the stick's heartbeats to the Hub.
//!
//! A heartbeat says the stick is alive and which settings it runs. It is built from the machine's own
//! files, signed with the stick's secret and sent over a direct connection, never through the
//! proxy settings of the contestant's session.

mod boot;
mod commands;
mod enrolment;
mod evidence;
mod messages;
mod pause;
mod queue;
mod recordings;
mod session;

pub use boot::{protection, report_boot};
pub use commands::{AlertKind, Executor, alert_screenshot_id};
#[cfg(unix)]
pub use messages::serve as serve_messages;
pub use messages::{
    Answer, Desk, Entry, Sender, identity_required, keep_identity_required, keep_message,
};
pub use queue::{MAX_PAYLOAD_BYTES, MAX_PENDING, QUEUE_FOLDER, Queue, write_atomically};
pub use recordings::{RecordingError, encrypt_recording};

use std::collections::{BTreeSet, hash_map::RandomState};
use std::fs;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ck_agent_config::{
    PendingEnrolment, Root, applied_sites_sha256, blocking_problems, boot_secret_path, firewall,
    read_applied_config, read_boot_secret, read_trimmed,
};
use ck_protocol::{
    ConfigTrust, Contest, ENROL_SECRET_ID, EVENT_SIGNATURE_DOMAIN, HEARTBEAT_PATH,
    HEARTBEAT_SIGNATURE_DOMAIN, Heartbeat, HeartbeatReply, RecorderState, RecorderStatus,
    RecordingMode, SIGNATURE_HEADER, STICK_HEADER, StickConfig, Timestamp,
};
use session::{BootSigner, ReportSignature};
use ureq::http::{StatusCode, request::Builder};

/// The root-only copy of the settings that `ck-agent apply-config` writes at boot.
const CONFIG_COPY: &str = "etc/ck/config.json";
/// Where events go. A duplicate receipt for the sent sequence counts as delivery.
pub const EVENTS_PATH: &str = "/api/v1/events";
/// The status page of the proxy in front of the Hub, as data.
const STATUS_PATH: &str = "/status.json";
/// Where the last heartbeat sequence is kept, in the folder systemd makes writable for the uplink.
/// Events sent in one `flush`: each one is a request with its own connection.
const MAX_PER_FLUSH: usize = 100;
/// Events a stick sends a minute while it works off a backlog. The Hub refuses a stick above 120
/// messages a minute, heartbeats included; going over would shut out the heartbeats, and with them
/// the commands, for the rest of that minute.
const EVENTS_PER_MINUTE: u64 = 100;
/// The longest base wait between rounds that get nothing through, so a stick is back soon after the
/// network is.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// Time after which a flush stops starting new requests.
const FLUSH_BUDGET: Duration = Duration::from_secs(20);
const SEQUENCE_FILE: &str = "var/lib/ck/queue/heartbeat.json";
/// The most the Hub may answer with. A full list of allowed sites is about 52 KB, and a reply may
/// carry an old and a new one next to other commands.
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;
/// How long one heartbeat may take. A slow network must not make the next one late.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("No settings were found at /{CONFIG_COPY}. The agent has not applied them yet.")]
    NoSettings,
    #[error("The settings at /{CONFIG_COPY} are not valid: {0}")]
    BadSettings(String),
    #[error("The file /{CONFIG_COPY} could not be read: {0}")]
    Io(#[source] std::io::Error),
    #[error("The Hub did not accept the heartbeat: HTTP {0}")]
    Rejected(u16),
    #[error("The Hub address must use HTTPS (or HTTP to this computer). Nothing was sent.")]
    InsecureAddress,
    #[error("The Hub could not be reached: {0}")]
    Unreachable(String),
    #[error("The Hub answered but its reply could not be read: {0}")]
    IncompleteReply(String),
    #[error("The event queue reported a problem: {0}")]
    Queue(String),
    #[error("The Hub address must use HTTPS for enrolment.")]
    EnrolmentAddress,
    #[error("The Hub rejected the enrolment: HTTP {0}")]
    EnrolmentRejected(u16),
    #[error("The Hub could not be reached to enrol this stick.")]
    EnrolmentConnection,
    #[error("The Hub did not confirm the enrolment of this stick.")]
    EnrolmentAnswer,
    #[error("This stick has not been enrolled yet.")]
    EnrolmentPending,
    #[error("The enrolment state could not be used: {0}")]
    EnrolmentState(#[source] ck_agent_config::Error),
    #[error("The Hub did not return a valid stick session.")]
    SessionReply,
    #[error("The uplink has not prepared this boot's signing key yet.")]
    SessionPending,
    #[error("The stick session state could not be used: {0}")]
    SessionState(#[source] std::io::Error),
    #[error("The stick must deliver more offline boots before rotating its credential.")]
    SessionBacklog,
}

/// Whether this image carries both the screen helper and the systemd service that runs it.
pub fn screen_unlock_supported(root: &Path) -> bool {
    root.join("usr/local/sbin/ck-screen").is_file()
        && root.join("etc/systemd/system/ck-screen@.service").is_file()
}

/// Whether this image carries the helper that takes a picture of the screen.
pub fn screenshot_supported(root: &Path) -> bool {
    root.join("usr/local/bin/ck-screenshot").is_file()
}

/// Whether this image carries the recorder and the service that runs it, which the Hub can then start
/// and stop.
pub fn recording_control_supported(root: &Path) -> bool {
    root.join("usr/local/bin/ck-recorder").is_file()
        && root
            .join("etc/systemd/system/ck-recorder.service")
            .is_file()
}

/// One stick's reporting state: who it is, which boot this is, and the next sequence number.
pub struct Uplink {
    root: PathBuf,
    config: StickConfig,
    settings_sha256: String,
    enrolment: Option<PendingEnrolment>,
    boot_id: String,
    seq: u64,
    session: Option<BootSigner>,
    session_secret_id: String,
    session_retry: Option<Instant>,
    bound_boots: BTreeSet<String>,
    boot_probe_cursor: usize,
    fallback_proxy: bool,
}

/// Squid's fallback-only CONNECT listener. The network lock admits only the trusted slice here.
pub const FALLBACK_PROXY: &str = "http://127.0.0.1:313";

impl Uplink {
    /// Reads the settings the agent applied. `root` is `/` on the stick, a folder in tests.
    pub fn load(root: &Path) -> Result<Self, Error> {
        let bytes = fs::read(root.join(CONFIG_COPY)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NoSettings
            } else {
                Error::Io(e)
            }
        })?;
        let root_path = Root::new(root);
        let (mut config, enrolment) = read_applied_config(&root_path, &bytes)
            .map_err(|error| Error::BadSettings(error.to_string()))?;
        let problems = blocking_problems(&config);
        if !problems.is_empty() {
            let text: Vec<String> = problems.iter().map(ToString::to_string).collect();
            return Err(Error::BadSettings(text.join("; ")));
        }
        let boot_id = read_trimmed(root, "proc/sys/kernel/random/boot_id").unwrap_or_default();
        // A restart of the service in the middle of a boot carries on the sequence. Starting again
        // at 1 would make the Hub refuse every heartbeat until it passed the old number.
        let seq = saved_sequence(root, &boot_id);
        let settings_sha256 = ck_crypto::sha256_hex(&bytes);
        let mut session_secret_id = ENROL_SECRET_ID.to_owned();
        match read_boot_secret(&boot_secret_path(&root_path, &settings_sha256)) {
            Ok((id, token)) => {
                config.token = token;
                session_secret_id = id;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::SessionState(error)),
        }
        session::clear_stale_staging(root, &config.stick_id, &settings_sha256);
        let session = BootSigner::load(root, &config.stick_id, &boot_id)
            .filter(|signer| signer.matches_config(&settings_sha256));
        Ok(Self {
            root: root.to_path_buf(),
            config,
            settings_sha256,
            enrolment,
            boot_id,
            seq,
            session,
            session_secret_id,
            session_retry: None,
            bound_boots: BTreeSet::new(),
            boot_probe_cursor: 0,
            fallback_proxy: false,
        })
    }

    /// When DNS is pinned to Squid, tunnel trusted Hub requests through it with TLS still end-to-end.
    pub fn set_fallback_proxy(&mut self, open: bool) {
        self.fallback_proxy = open;
    }

    /// The signed HTTPS authority to admit on the protected fallback listener.
    #[must_use]
    pub fn fallback_hub(&self) -> Option<String> {
        let url = self.url()?.parse::<ureq::http::Uri>().ok()?;
        let authority = url.authority()?;
        if url.scheme_str() != Some("https") || !enrolment::permits_secret(&url.to_string()) {
            return None;
        }
        let host = authority.host();
        host.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-:[]".contains(&byte))
            .then(|| format!("{host}:{}", authority.port_u16().unwrap_or(443)))
    }

    /// The address heartbeats go to, or `None` when the admin set no server (no reporting).
    #[must_use]
    pub fn url(&self) -> Option<String> {
        self.address(HEARTBEAT_PATH)
    }

    fn address(&self, path: &str) -> Option<String> {
        let base = self.config.settings.api.url.trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        let url = format!("{base}{path}");
        // Events, recordings and heartbeats must not cross a network in plain text.
        if !enrolment::permits_secret(&url) {
            tracing::warn!("the Hub address must be https, so nothing is sent to it");
            return None;
        }
        Some(url)
    }

    #[must_use]
    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.config.settings.api.heartbeat_s.max(1))
    }

    /// The contest in the stick's settings.
    #[must_use]
    pub fn contest(&self) -> &Contest {
        &self.config.settings.contest
    }

    #[must_use]
    pub fn settings(&self) -> &ck_protocol::Settings {
        &self.config.settings
    }

    #[must_use]
    pub fn contest_window(&self) -> Option<ck_protocol::ContestWindow> {
        ck_agent_config::effective_contest_window(
            &Root::new(&self.root),
            &self.settings_sha256,
            self.config.settings.contest_window,
        )
    }

    #[must_use]
    pub fn recording_mode(&self) -> RecordingMode {
        self.config.settings.recording.mode
    }

    /// The next heartbeat. The sequence number goes up by one each time, starting at 1 every boot,
    /// so the Hub can see when a message was lost.
    pub fn next_heartbeat(&mut self, now: Timestamp, recorder: RecorderState) -> Heartbeat {
        self.seq += 1;
        if let Err(error) = save_sequence(&self.root, &self.boot_id, self.seq) {
            tracing::warn!("the heartbeat sequence cannot be kept: {error}");
        }
        let settings = &self.config.settings;
        Heartbeat {
            screen_unlock: screen_unlock_supported(&self.root),
            screenshot: screenshot_supported(&self.root),
            recording_control: recording_control_supported(&self.root),
            stick_id: self.config.stick_id.clone(),
            boot_id: self.boot_id.clone(),
            seq: self.seq,
            sent_at: now,
            uptime_s: uptime_seconds(&self.root),
            hostname: read_trimmed(&self.root, "proc/sys/kernel/hostname").unwrap_or_default(),
            image_version: read_trimmed(&self.root, "etc/ck/image-version").unwrap_or_default(),
            config_sha256: read_trimmed(&self.root, "etc/ck/config.sha256").unwrap_or_default(),
            team: settings.team.trim().to_owned(),
            site: settings.site.trim().to_owned(),
            recording: RecorderStatus {
                mode: settings.recording.mode,
                state: recorder,
            },
            allowed_sites_sha256: Some(applied_sites_sha256(&Root::new(&self.root), settings)),
            firewall: firewall(&Root::new(&self.root), settings),
            identity_required: Some(identity_required(&self.root, settings)),
            config_trust: config_trust(&self.root),
            // Reported once the queue can say where this boot's chain ends.
            event_head: None,
            // Filled in by the agent, which knows the network and Bluetooth tools.
            connectivity: None,
            capabilities: {
                let mut capabilities = Vec::new();
                if self.session.is_some() {
                    capabilities.push(ck_protocol::capability::SESSION.to_owned());
                }
                // Without a recipient the stick keeps no evidence and cannot take a `Note`.
                if settings.data_recipient.is_some() {
                    capabilities.push(ck_protocol::capability::EVIDENCE.to_owned());
                }
                capabilities
            },
            contest_window_sha256: self.contest_window().map(|window| window.sha256()),
            queue: None,
            protection: Some(protection(&self.root)),
            clock_offset_ms: None,
            // Filled in by the agent, which reads the devices.
            devices_sha256: None,
            battery: None,
        }
    }

    /// Adds the delivery state and capabilities available when the event queue is open.
    pub fn heartbeat_with_queue(
        &mut self,
        now: Timestamp,
        recorder: RecorderState,
        queue: Option<&Queue>,
    ) -> Heartbeat {
        let mut heartbeat = self.next_heartbeat(now, recorder);
        if let Some(queue) = queue
            && let Err(error) = self.report_queue(queue, &mut heartbeat)
        {
            tracing::warn!("the queue could not be reported: {error}");
        }
        heartbeat
    }

    fn report_queue(&self, queue: &Queue, heartbeat: &mut Heartbeat) -> Result<(), Error> {
        let (stick, boot) = self.identity();
        let (head, mut state) = queue.report(stick, boot, heartbeat.sent_at)?;
        match self.pending_recordings() {
            Ok(count) => state.recordings_pending = u32::try_from(count).unwrap_or(u32::MAX),
            Err(error) => tracing::warn!("recordings could not be counted: {error}"),
        }
        heartbeat.event_head = head;
        heartbeat.queue = Some(state);
        heartbeat
            .capabilities
            .push(ck_protocol::capability::RESEND.to_owned());
        Ok(())
    }

    /// Signs `heartbeat` with the stick's secret and sends it: [`Error::Rejected`] when the Hub
    /// answers with an error status, [`Error::Unreachable`] when there is no answer.
    pub fn send(&self, url: &str, heartbeat: &Heartbeat) -> Result<(), Error> {
        self.send_heartbeat(url, heartbeat).map(|_| ())
    }

    /// Like [`Uplink::send`], and also returns what the Hub answered: the commands for this stick.
    /// An answer that is empty or not a reply (an older Hub) means no commands, not an error.
    pub fn send_heartbeat(
        &self,
        url: &str,
        heartbeat: &Heartbeat,
    ) -> Result<HeartbeatReply, Error> {
        let body = serde_json::to_vec(heartbeat).expect("a heartbeat always serializes");
        let auth = self
            .session
            .as_ref()
            .map(|session| session.sign(HEARTBEAT_SIGNATURE_DOMAIN, &body));
        let answer = accepted_body(self.post(url, &body, auth.as_ref())?)?;
        if answer.iter().all(u8::is_ascii_whitespace) {
            return Ok(HeartbeatReply::default());
        }
        Ok(parse_reply(&answer))
    }

    /// How long to wait after `failures` rounds in a row in which nothing got through: the interval
    /// doubled each time up to [`LONGEST_WAIT`], plus up to half as much again at random, so the
    /// sticks of a venue do not all come back in the same second.
    #[must_use]
    pub fn wait_after(&self, failures: u32) -> Duration {
        let interval = self.interval();
        if failures == 0 {
            return interval;
        }
        let wait = interval
            .saturating_mul(1 << failures.min(6))
            .min(LONGEST_WAIT.max(interval));
        // The standard library's per-process random keys: enough to spread sticks out.
        let random = RandomState::new().hash_one(failures);
        let spread = u64::try_from(wait.as_millis() / 2).unwrap_or(u64::MAX);
        wait.saturating_add(Duration::from_millis(random % spread.saturating_add(1)))
    }

    /// How many events one `flush` may send, so that one flush per interval stays within
    /// [`EVENTS_PER_MINUTE`].
    fn flush_limit(&self) -> usize {
        let share = self.interval().as_secs().saturating_mul(EVENTS_PER_MINUTE) / 60;
        usize::try_from(share).map_or(MAX_PER_FLUSH, |share| share.clamp(1, MAX_PER_FLUSH))
    }

    /// What the Hub's status page says: `Some(false)` when it says the Hub is down. `None` when
    /// there is no readable answer: the network is down too, or no proxy serves the page. The
    /// answer is not signed, so it only words a notice and never decides what happens to a report.
    #[must_use]
    pub fn hub_up_by_status_page(&self) -> Option<bool> {
        let url = self.address(STATUS_PATH)?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(SEND_TIMEOUT))
            .build()
            .into();
        let body = agent
            .get(&url)
            .call()
            .ok()?
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER_BYTES)
            .read_to_vec()
            .ok()?;
        let page: serde_json::Value = serde_json::from_slice(&body).ok()?;
        match page.get("hub")?.as_str()? {
            "up" => Some(true),
            "down" => Some(false),
            _ => None,
        }
    }

    /// The address events go to, or `None` when the admin set no server.
    #[must_use]
    pub fn events_url(&self) -> Option<String> {
        self.address(EVENTS_PATH)
    }

    /// The stick this agent reports for, and the id of this boot: what the queue needs to chain
    /// events.
    #[must_use]
    pub fn identity(&self) -> (&ck_protocol::StickId, &str) {
        (&self.config.stick_id, &self.boot_id)
    }

    /// Sends the waiting events in order, keeping each as a `.sent` copy once the Hub has it, and
    /// stops at the first one that does not get through so the order is kept. Returns how many
    /// were sent.
    ///
    /// A matching duplicate receipt counts as delivery. A 400, 413 or 422 sets an event aside.
    /// An error is returned only when nothing was sent. Undelivered events stay in the queue.
    ///
    /// One call sends at most the interval's share of `EVENTS_PER_MINUTE`, and never more than `MAX_PER_FLUSH`, so a long backlog does not hold up the
    /// heartbeats and commands that share the loop; the next round sends the rest.
    pub fn flush(&self, queue: &Queue, url: &str) -> Result<usize, Error> {
        let mut sent = 0;
        let started = Instant::now();
        for (attempts, (counter, event, stored_signature)) in queue
            .signed_pending()?
            .into_iter()
            .take(self.flush_limit())
            .enumerate()
        {
            // Slow answers must not hold the loop for minutes either. The first request always
            // runs; refusals count as attempts too.
            if attempts > 0 && started.elapsed() >= FLUSH_BUDGET {
                break;
            }
            let body = event.canonical_bytes();
            let newly_signed = stored_signature.is_none();
            let auth = match (&self.session, stored_signature) {
                (Some(_), Some(signature)) => Some(signature),
                (Some(signer), None) if event.boot_id == self.boot_id => {
                    Some(signer.sign(EVENT_SIGNATURE_DOMAIN, &body))
                }
                (Some(signer), None) if !signer.online() => Some(
                    self.offline_signer(&event.boot_id)
                        .sign(EVENT_SIGNATURE_DOMAIN, &body),
                ),
                // A pre-upgrade archived event can be requeued without its historical signature.
                (Some(_), None) => {
                    queue.set_aside(counter)?;
                    continue;
                }
                (None, _) => None,
            };
            if newly_signed && let Some(signature) = &auth {
                queue.keep_signature(counter, &event, signature)?;
            }
            let result = self
                .post(url, &body, auth.as_ref())
                .and_then(|(status, answer)| {
                    if duplicate_event(status, &answer, event.seq) {
                        Ok(())
                    } else {
                        accepted_body((status, answer)).map(drop)
                    }
                });
            match result {
                Ok(()) => {
                    queue.archive(counter)?;
                    sent += 1;
                }
                // The Hub will never take this one; keeping it would block every later event.
                Err(Error::Rejected(status @ (400 | 413 | 422))) => {
                    tracing::warn!(
                        status,
                        "the Hub refuses an event for good; setting it aside"
                    );
                    queue.set_aside(counter)?;
                }
                Err(error) => return if sent == 0 { Err(error) } else { Ok(sent) },
            }
        }
        Ok(sent)
    }

    /// A stick that is rotating its credential has no key to sign a report or an upload with yet: it must wait.
    pub(crate) fn must_wait_for_session(&self, signed: bool) -> bool {
        !signed && self.session_secret_id != ENROL_SECRET_ID
    }

    /// Posts `body` signed with the stick's secret and returns the answer's body, at most
    /// `MAX_ANSWER_BYTES` of it.
    fn post(
        &self,
        url: &str,
        body: &[u8],
        auth: Option<&ReportSignature>,
    ) -> Result<(StatusCode, Vec<u8>), Error> {
        // A stored next credential can only sign a session request, never a boot report.
        if self.must_wait_for_session(auth.is_some()) {
            return Err(Error::SessionPending);
        }
        let builder = self.report_headers(Builder::new(), body, auth);
        self.post_response(url, body, builder)
    }

    fn report_headers(
        &self,
        builder: Builder,
        body: &[u8],
        auth: Option<&ReportSignature>,
    ) -> Builder {
        if let Some(auth) = auth {
            auth.headers(builder)
        } else {
            builder.header(SIGNATURE_HEADER, ck_crypto::sign(&self.config.token, body))
        }
    }

    fn post_response(
        &self,
        url: &str,
        body: &[u8],
        builder: Builder,
    ) -> Result<(StatusCode, Vec<u8>), Error> {
        // Every send passes here, so a caller that skipped `address` still cannot use plain http.
        if !enrolment::permits_secret(url) {
            return Err(Error::InsecureAddress);
        }
        if self.enrolment_pending()? {
            return Err(Error::EnrolmentPending);
        }
        // Ignore the session's proxy settings; only the root-only fallback listener is trusted.
        let proxy = self
            .fallback_proxy
            .then(|| ureq::Proxy::new(FALLBACK_PROXY).expect("fixed proxy URL"));
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(proxy)
            // An answer from somewhere else (a venue's login page) is not the Hub's answer.
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(SEND_TIMEOUT))
            .build()
            .into();
        let request = builder
            .method("POST")
            .uri(url)
            .header(STICK_HEADER, self.config.stick_id.as_str())
            .header("content-type", "application/json")
            .body(body)
            .map_err(|_| Error::InsecureAddress)?;
        let mut response = agent
            .run(request)
            .map_err(|other| Error::Unreachable(other.to_string()))?;
        let status = response.status();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER_BYTES)
            .read_to_vec()
            .map_err(|e| Error::IncompleteReply(e.to_string()))?;
        Ok((status, body))
    }
}

fn accepted_body((status, body): (StatusCode, Vec<u8>)) -> Result<Vec<u8>, Error> {
    if status.is_success() {
        Ok(body)
    } else {
        Err(Error::Rejected(status.as_u16()))
    }
}

fn duplicate_event(status: StatusCode, body: &[u8], seq: u64) -> bool {
    status == StatusCode::CONFLICT && body == ck_protocol::duplicate_event_body(seq).as_bytes()
}

/// The commands of a heartbeat answer. A command this agent cannot read (an action it does not know,
/// from a newer Hub) is skipped on its own: one such command must not drop the lock or message that
/// comes with it in the same answer.
fn parse_reply(answer: &[u8]) -> HeartbeatReply {
    #[derive(serde::Deserialize)]
    struct Raw {
        #[serde(default)]
        commands: Vec<serde_json::Value>,
        // Optional and unsigned: a malformed value is dropped, never the commands beside it.
        hub_time: Option<serde_json::Value>,
    }
    let raw: Raw = match serde_json::from_slice(answer) {
        Ok(raw) => raw,
        Err(error) => {
            tracing::warn!("the Hub's answer to the heartbeat is not a reply: {error}");
            return HeartbeatReply::default();
        }
    };
    let commands = raw
        .commands
        .into_iter()
        .filter_map(|value| {
            let id = value["command"]["id"].as_str().unwrap_or("").to_owned();
            serde_json::from_value(value)
                .inspect_err(|error| {
                    if first_skip(&id) {
                        tracing::warn!(command = %id, "a command of the Hub is skipped: {error}");
                    }
                })
                .ok()
        })
        .collect();
    HeartbeatReply {
        commands,
        hub_time: raw
            .hub_time
            .and_then(|value| serde_json::from_value(value).ok()),
    }
}

/// Whether this is the first time a skipped command is seen, so the Hub resending it at every
/// heartbeat logs it once. The list is small and forgets the oldest ids.
fn first_skip(id: &str) -> bool {
    const REMEMBERED: usize = 64;
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.iter().any(|old| old == id) {
        return false;
    }
    if seen.len() == REMEMBERED {
        seen.remove(0);
    }
    seen.push(id.to_owned());
    true
}

/// Where `ck-recorder` writes what it is doing: `waiting`, `recording` or `lowdisk`.
pub const RECORDER_STATE_FILE: &str = "run/ck-recorder/state";

/// What the recorder is doing, from the mode the admin chose and whether `ck-recorder` runs.
#[must_use]
pub fn recorder_state(root: &Path, mode: RecordingMode, service_active: bool) -> RecorderState {
    if mode == RecordingMode::Off {
        return RecorderState::Off;
    }
    if !service_active {
        return RecorderState::Waiting;
    }
    // The service is active while it waits for its start time, so it says what it does itself. A
    // recorder that says nothing is not claimed to record.
    match read_trimmed(root, RECORDER_STATE_FILE).as_deref() {
        Some("recording") => RecorderState::Recording,
        Some("lowdisk") => RecorderState::LowDisk,
        _ => RecorderState::Waiting,
    }
}

/// What the stick made of its settings file at boot, as `ck-agent apply-config` kept it. A stick whose
/// agent never kept it says nothing.
fn config_trust(root: &Path) -> Option<ConfigTrust> {
    let text = read_trimmed(root, "etc/ck/config.trust")?;
    match text.split_whitespace().next()? {
        "verified" => Some(ConfigTrust::Verified),
        "rejected" => Some(ConfigTrust::Rejected),
        "unchecked" => Some(ConfigTrust::Unchecked),
        "missing" => Some(ConfigTrust::Missing),
        // A word this agent does not know is left out, as before: only the protocol's own Unknown is for a Hub
        // reading a newer stick.
        _ => None,
    }
}

/// Whole seconds elapsed since boot, parsed from `/proc/uptime` under `root`.
#[must_use]
pub fn uptime_seconds(root: &Path) -> u64 {
    read_trimmed(root, "proc/uptime")
        .and_then(|text| {
            text.split_whitespace()
                .next()?
                .split('.')
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedSequence {
    boot_id: String,
    seq: u64,
}

/// The last sequence sent in this boot, or 0 when there is none: a new boot starts at 1.
fn saved_sequence(root: &Path, boot_id: &str) -> u64 {
    fs::read(root.join(SEQUENCE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedSequence>(&bytes).ok())
        .filter(|saved| saved.boot_id == boot_id)
        .map_or(0, |saved| saved.seq)
}

fn save_sequence(root: &Path, boot_id: &str, seq: u64) -> Result<(), Error> {
    let path = root.join(SEQUENCE_FILE);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| Error::Queue(e.to_string()))?;
    }
    let saved = SavedSequence {
        boot_id: boot_id.to_owned(),
        seq,
    };
    write_atomically(
        &path,
        &serde_json::to_vec(&saved).expect("a sequence serializes"),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{first_skip, uptime_seconds};

    #[test]
    fn a_skipped_command_is_reported_once_and_the_list_stays_small() {
        assert!(first_skip("skip-a"));
        assert!(!first_skip("skip-a"));
        for n in 0..200 {
            first_skip(&format!("flood-{n}"));
        }
        // The oldest id was forgotten, so it is reported again; the newest is still remembered.
        assert!(first_skip("skip-a"));
        assert!(!first_skip("flood-199"));
    }

    #[test]
    fn uptime_seconds_parses_whole_seconds_and_defaults_to_zero() {
        let dir = TempDir::new().expect("temp dir");
        assert_eq!(uptime_seconds(dir.path()), 0);
        fs::create_dir_all(dir.path().join("proc")).expect("proc");
        fs::write(dir.path().join("proc/uptime"), "12345.67 54321.00\n").expect("uptime");
        assert_eq!(uptime_seconds(dir.path()), 12345);
    }
}

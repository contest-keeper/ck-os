//! `ck-agent`: the program on the contest stick. Each service of the image runs one of its
//! commands. Log lines go to stderr, where the journal collects them.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use ck_agent_config::{
    Error, Root, Trust, apply_basics, apply_branding, apply_docs, apply_files,
    apply_saved_replacement, block_bluetooth_wanted, bluetooth_unblock_needed, clear_docs_cache,
    clear_docs_ready, finish_bluetooth_unblock, load_for_boot, mark_missing_if_recorded,
    write_refusal, write_trust,
};
use ck_agent_uplink::{QUEUE_FOLDER, Queue, Uplink, recorder_state};
use clap::{Parser, Subcommand};

mod admin_account;
mod alerts;
mod battery;
mod bluetooth;
mod connectivity;
mod countdown;
mod devices;
mod fallback;
mod fallback_actions;
mod frames;
mod hub_commands;
mod offline;
mod self_test;

/// The settings file is missing, so the image keeps its defaults. The service treats this
/// differently from a real failure.
const EXIT_NO_SETTINGS: u8 = 3;
/// Where the contestant's messages window connects; systemd makes the folder on the stick.
const MESSAGES_SOCKET: &str = "run/ck-messages/socket";
const ENROLMENT_RETRY: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Parser)]
#[command(
    name = "ck-agent",
    version,
    about = "The Contest Keeper agent on the stick",
    long_about = "The Contest Keeper agent on the stick. Supports Keeper OS enrolment schema 3. Checks settings signatures (signed settings 1). Unpacks signed archives (offline docs 1)."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the countdown text for the desktop panel.
    Countdown {
        /// Emit the one-line XFCE panel markup instead of opening the countdown window.
        #[arg(long)]
        line: bool,
    },
    /// Read the admin's settings from the CKCONFIG partition and apply them to this machine
    ApplyConfig {
        /// The folder that stands for `/` (only for tests; the stick uses `/`)
        #[arg(long, default_value = "/")]
        root: PathBuf,
    },
    /// Send a heartbeat to the Hub every few seconds (the settings say how often)
    Uplink {
        /// The folder that stands for `/` (only for tests; the stick uses `/`)
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// Send one heartbeat and stop, for tests
        #[arg(long)]
        once: bool,
    },
    /// Apply or clean up the temporary network policy through the root systemd service.
    Fallback { action: fallback_actions::Action },
    /// Upload a batch of completed recordings and apply local retention
    UploadRecordings {
        /// The folder that stands for / in tests
        #[arg(long, default_value = "/")]
        root: PathBuf,
    },
    /// Encrypt one recording from standard input to standard output.
    EncryptRecording {
        /// The age X25519 public key from the stick's settings.
        #[arg(long)]
        recipient: String,
    },
    /// Add an event to the queue `uplink` sends from, for tools and tests
    Enqueue {
        /// The folder that stands for `/` (only for tests; the stick uses `/`)
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// What happened: `login` or `submission`
        kind: String,
        /// The details, as JSON. Never a password, a cookie or a session id
        payload: String,
    },
    /// Serve the proxy's ICAP requests: tell the Hub who logs in and what they submit, and on a
    /// machine started for observation also write what the traffic looks like, never its values
    Capture {
        /// The folder that stands for `/` (only for tests; the stick uses `/`)
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// Where to listen; only this machine can connect
        #[arg(long, default_value = "127.0.0.1:1344")]
        listen: String,
        /// Where the observation lines go, for example the serial port; the journal when left out
        #[arg(long)]
        write_to: Option<PathBuf>,
        /// Write the observation lines only on a machine started with the OEM string `ck-observe=1`
        #[arg(long)]
        observe_if_requested: bool,
    },
    /// Report what is applied on this machine, for the VM test
    SelfTest {
        /// The folder that stands for `/` (only for tests; the stick uses `/`)
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// Do nothing unless the machine was started as a test machine
        #[arg(long)]
        only_if_requested: bool,
        /// Write the report to this serial port instead of printing it
        #[arg(long)]
        serial: Option<PathBuf>,
    },
}

/// Squid's own access log, in its default format.
const PROXY_LOG: &str = "var/log/squid/access.log";
/// Where the place reached in that log is kept, so a restart does not send it again.
const NETWORK_STATE: &str = "var/lib/ck/netlog/offset";
/// The `VJudge` run ids this stick submitted: written by the capture service, read by the alerts.
const VJUDGE_RUNS: &str = "var/lib/ck/netlog/vjudge-runs";
const NETWORK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .without_time()
        .with_ansi(false)
        .init();

    match cli.command {
        Command::Countdown { line } => countdown::show(line),
        Command::ApplyConfig { root } => apply_config(&Root::new(root)),
        Command::Uplink { root, once } => uplink(&root, once),
        Command::Fallback { action } => fallback_actions::run(action),
        Command::UploadRecordings { root } => upload_recordings(&root),
        Command::EncryptRecording { recipient } => encrypt_recording(&recipient),
        Command::Enqueue {
            root,
            kind,
            payload,
        } => enqueue(&root, &kind, &payload),
        Command::Capture {
            root,
            listen,
            write_to,
            observe_if_requested,
        } => capture(&root, &listen, write_to.as_deref(), observe_if_requested),
        Command::SelfTest {
            root,
            only_if_requested,
            serial,
        } => self_test(&root, only_if_requested, serial.as_deref()),
    }
}

fn apply_config(root: &Root) -> ExitCode {
    let docs_ready = clear_docs_ready(root)
        .inspect_err(|error| {
            tracing::warn!("cannot clear the offline documentation marker: {error}");
        })
        .is_ok();
    if let Err(error) = apply_saved_replacement(root) {
        tracing::error!("the saved list of allowed sites was not applied: {error}");
    }
    let booted = match load_for_boot(root) {
        Ok(booted) => booted,
        Err(Error::SettingsMissing(path)) => {
            tracing::error!("no settings at {path}; keeping the image defaults");
            // Whatever was recorded before must not keep saying the settings are verified.
            if let Err(error) = mark_missing_if_recorded(root) {
                tracing::error!("cannot keep what the settings check found: {error}");
            }
            return ExitCode::from(EXIT_NO_SETTINGS);
        }
        Err(Error::SettingsRejected { sha256, reason }) => {
            tracing::error!(
                "the settings file was refused ({reason}) and no settings were verified before it; keeping the image defaults"
            );
            record_trust(root, &Trust::Rejected(sha256));
            note_refusal(root, &format!("The settings file was refused: {reason}."));
            return ExitCode::from(EXIT_NO_SETTINGS);
        }
        Err(error @ Error::KeysMissing(_)) => {
            note_refusal(root, &error.to_string());
            tracing::error!("no settings can be checked, so none are applied: {error}");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            tracing::error!("cannot use the settings, keeping the image defaults: {error}");
            note_refusal(root, &error.to_string());
            return ExitCode::FAILURE;
        }
    };
    record_trust(root, &booted.trust);
    let loaded = booted.loaded;
    // The stick id is not secret; the token and the file content are never logged.
    tracing::info!(stick = %loaded.config.stick_id, sha256 = %loaded.sha256, "settings read");

    // A failing step must not skip the ones after it: the admin password, the hostname and the radio
    // blocks do not depend on the files written before them. The exit code still says it failed.
    let mut failed = false;
    if let Err(error) = apply_basics(root, &loaded) {
        tracing::error!("applying the settings failed: {error}");
        failed = true;
    }
    if let Err(error) = apply_branding(root, &loaded) {
        tracing::error!("applying the branding failed: {error}");
        failed = true;
    }
    if let Err(error) = apply_files(root, &loaded) {
        tracing::error!("placing the files failed: {error}");
        failed = true;
    }
    if docs_ready {
        // A refused or missing file keeps the last verified cache; only a stick with no key to check clears it.
        let result = match booted.trust {
            Trust::Verified => apply_docs(root, &loaded),
            Trust::Unchecked => clear_docs_cache(root),
            _ => Ok(()),
        };
        if let Err(error) = result {
            tracing::warn!("offline documentation is unavailable: {error}");
            // The Documentation page would only say that there is none: the contestant must hear it was selected.
            if !loaded.config.settings.docs.is_empty() {
                note_docs_failure(root, &error.to_string());
            }
        }
    }
    if root.is_real_root() {
        set_running_hostname(&loaded.config.computer_name());
        if block_bluetooth_wanted(root, loaded.config.settings.block_bluetooth) {
            block_bluetooth();
        } else if bluetooth_unblock_needed(root) {
            if unblock_bluetooth() {
                if let Err(error) = finish_bluetooth_unblock(root) {
                    tracing::error!("cannot note that Bluetooth is on again: {error}");
                    failed = true;
                }
            } else {
                // The note stays, so the next boot tries again.
                failed = true;
            }
        }
        if loaded.config.settings.block_usb_storage {
            apply_usb_storage_rules();
        }
        set_admin_password(loaded.config.settings.admin_password_hash.as_deref());
        // Also when the Wi-Fi was removed: the old connection file is gone and NetworkManager must forget it.
        reload_network_connections();
    }
    if failed {
        return ExitCode::FAILURE;
    }
    tracing::info!("settings applied");
    ExitCode::SUCCESS
}

/// Leaves the reason for the contestant's screen: without it a refused file looks like a stick that was never set up.
fn note_refusal(root: &Root, reason: &str) {
    let text = format!(
        "The settings for this contest were not applied, so this computer runs with its default settings.\nPlease tell an organiser.\n\n{reason}\n"
    );
    if let Err(error) = write_refusal(root, &text) {
        tracing::error!("cannot keep the reason the settings were refused: {error}");
    }
}

/// Leaves the reason the offline documentation could not be prepared for the contestant's screen.
fn note_docs_failure(root: &Root, reason: &str) {
    let text = format!(
        "The offline documentation selected for this contest could not be prepared, so the Documentation page is empty.\nPlease tell an organiser.\n\n{reason}\n"
    );
    if let Err(error) = write_refusal(root, &text) {
        tracing::error!("cannot keep the reason the documentation failed: {error}");
    }
}

/// Keeps what the stick made of its settings file, which every heartbeat reports. Failing to keep it
/// never stops the settings from being applied.
fn record_trust(root: &Root, trust: &Trust) {
    if let Err(error) = write_trust(root, trust) {
        tracing::error!("cannot keep what the settings check found: {error}");
    }
}

/// Gives `admin` the password the admin chose. Without a hash the account is locked, also when an
/// earlier boot had set a password. A failed `chpasswd`
/// leaves it locked (nobody can use sudo); a failed lock is logged, and the rest of the settings still apply.
fn set_admin_password(hash: Option<&str>) {
    match admin_account::set_password(
        std::path::Path::new("chpasswd"),
        std::path::Path::new("passwd"),
        hash,
    ) {
        Ok(admin_account::Outcome::Set) => tracing::info!("admin password set"),
        Ok(admin_account::Outcome::Locked) => {
            tracing::info!("no admin password in the settings; the admin account is locked");
        }
        Err(error) => {
            tracing::error!("cannot set the admin password, the account stays locked: {error}");
        }
    }
}

/// Makes udev read the rules `apply-config` wrote and run them on the devices that are already there.
fn apply_usb_storage_rules() {
    for arguments in [
        &["control", "--reload"][..],
        &["trigger", "--subsystem-match=usb", "--action=add"][..],
        &["settle", "--timeout=20"][..],
    ] {
        if let Err(error) = hub_commands::run("udevadm", arguments) {
            // Without a running udev the later steps would only wait for events that never come.
            tracing::warn!("USB storage is not blocked: {error}");
            return;
        }
    }
    tracing::info!("USB storage blocked, except the stick itself");
}

/// Switches Bluetooth off for this boot. It runs at every boot, because the radio's state is not
/// kept across reboots on every machine. A machine without the tool or a radio is not an error.
fn block_bluetooth() {
    match hub_commands::run("rfkill", &["block", "bluetooth"]) {
        Ok(()) => tracing::info!("Bluetooth blocked"),
        Err(error) => tracing::warn!("Bluetooth is not blocked: {error}"),
    }
}

/// Switches Bluetooth on again when an earlier boot blocked it and the settings no longer ask for it.
/// `true` when the radio is on again (or there is none to switch).
fn unblock_bluetooth() -> bool {
    match hub_commands::run("rfkill", &["unblock", "bluetooth"]) {
        Ok(()) => {
            tracing::info!("Bluetooth unblocked");
            true
        }
        Err(error) => {
            tracing::warn!("Bluetooth stays as it is: {error}");
            false
        }
    }
}

/// Makes `NetworkManager` read the connection files again, so the venue network is known even when
/// `NetworkManager` started before the agent. No password is on the command line.
fn reload_network_connections() {
    match hub_commands::run("nmcli", &["connection", "reload"]) {
        Ok(()) => tracing::info!("network connections reloaded"),
        Err(error) => tracing::warn!("the connections were not reloaded: {error}"),
    }
}

/// The login and the submissions go to the Hub on every stick. The shape of the traffic is written
/// only on a test machine that was started on purpose, so a real stick never records even that.
fn capture(
    root: &std::path::Path,
    listen: &str,
    write_to: Option<&std::path::Path>,
    observe_if_requested: bool,
) -> ExitCode {
    let observe = !observe_if_requested || self_test::oem_string_present(root, "ck-observe=1");
    let listener = match std::net::TcpListener::bind(listen) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!("cannot listen on {listen}: {error}");
            return ExitCode::FAILURE;
        }
    };
    // Without observation the rule makes no notes, so this is never written to.
    let sink: Box<dyn Write + Send> = match (observe, write_to) {
        (false, _) => Box::new(std::io::sink()),
        (true, Some(path)) => match OpenOptions::new().append(true).create(true).open(path) {
            Ok(file) => Box::new(file),
            Err(error) => {
                tracing::error!("cannot write to {}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        },
        (true, None) => Box::new(std::io::stderr()),
    };
    tracing::info!(%listen, observe, "watching the contest site for logins and submissions");
    let events = queued_events(root);
    follow_proxy_log(root, &events);
    match ck_capture::serve(
        &listener,
        Box::new(ck_capture::Rules(vec![
            Box::new(ck_capture::Codeforces::new(observe)),
            Box::new(ck_capture::Vjudge::new().keeping_runs_in(root.join(VJUDGE_RUNS))),
        ])),
        sink,
        Box::new(Shared(events)),
        "CKCAP ",
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("capture stopped: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The proxy's log of what it carried and refused goes to the Hub as network events, on every stick.
/// It runs in this process because the queue's chain is only kept in order by one writer.
fn follow_proxy_log(root: &std::path::Path, events: &std::sync::Arc<dyn ck_capture::EventSink>) {
    let log = root.join(PROXY_LOG);
    let state = root.join(NETWORK_STATE);
    let events = std::sync::Arc::clone(events);
    let uptime = i64::try_from(ck_agent_uplink::uptime_seconds(root)).unwrap_or(i64::MAX);
    let since = time::OffsetDateTime::now_utc()
        .unix_timestamp()
        .saturating_sub(uptime);
    std::thread::spawn(move || {
        ck_capture::follow_network(&log, &state, since, &events, NETWORK_INTERVAL);
    });
}

/// The stick's clock, in UTC.
fn now() -> ck_protocol::Timestamp {
    ck_protocol::Timestamp::from(time::OffsetDateTime::now_utc())
}

/// What runs beside the heartbeats: the messages window, the proxy alerts and the Bluetooth alerts.
fn watch_in_background(
    root: &std::path::Path,
    uplink: &Uplink,
    once: bool,
) -> bluetooth::SharedTraffic {
    if once {
        return bluetooth::SharedTraffic::default();
    }
    answer_messages(root, uplink);
    alerts::watch(root, &root.join(PROXY_LOG), &root.join(VJUDGE_RUNS));
    bluetooth::watch(root)
}

/// Lets two threads use the one queue.
struct Shared(std::sync::Arc<dyn ck_capture::EventSink>);

impl ck_capture::EventSink for Shared {
    fn send(&self, kind: ck_capture::EventKind, payload: serde_json::Value) -> Result<(), String> {
        self.0.send(kind, payload)
    }
}

/// Events a rule makes go into the queue the uplink sends from, in the chain of this boot. A stick
/// with no settings has no identity to sign them with, so its events are dropped.
struct QueuedEvents {
    queue: Queue,
    stick: ck_protocol::StickId,
    boot: String,
}

impl ck_capture::EventSink for QueuedEvents {
    fn send(&self, kind: ck_capture::EventKind, payload: serde_json::Value) -> Result<(), String> {
        let kind = match kind {
            ck_capture::EventKind::Login => ck_protocol::EventKind::Login,
            ck_capture::EventKind::Submission => ck_protocol::EventKind::Submission,
            ck_capture::EventKind::Network => ck_protocol::EventKind::Network,
        };
        // Serialized by `LazyEvents::ready`'s mutex so the queue's hash chain stays ordered.
        self.queue
            .push(&self.stick, &self.boot, kind, payload, now())
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Opens the queue on the first event it can, and tries again on the next one while it cannot
/// (settings may arrive after the capture service has started).
struct LazyEvents {
    root: PathBuf,
    ready: std::sync::Mutex<Option<QueuedEvents>>,
    warned: std::sync::atomic::AtomicBool,
}

impl LazyEvents {
    fn open(&self) -> Result<QueuedEvents, String> {
        let uplink = Uplink::load(&self.root).map_err(|e| e.to_string())?;
        let queue = Queue::open_system(&self.root).map_err(|e| e.to_string())?;
        let (stick, boot) = uplink.identity();
        Ok(QueuedEvents {
            queue,
            stick: stick.clone(),
            boot: boot.to_owned(),
        })
    }
}

impl ck_capture::EventSink for LazyEvents {
    fn send(&self, kind: ck_capture::EventKind, payload: serde_json::Value) -> Result<(), String> {
        let mut ready = self.ready.lock().map_err(|e| e.to_string())?;
        if ready.is_none() {
            match self.open() {
                Ok(events) => *ready = Some(events),
                Err(error) => {
                    // Say it once, not for every event.
                    if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        tracing::warn!("events cannot be queued yet, so they are dropped: {error}");
                    }
                    return Err(error);
                }
            }
        }
        match ready.as_ref() {
            Some(events) => events.send(kind, payload),
            None => Err("no queue".to_owned()),
        }
    }
}

fn queued_events(root: &std::path::Path) -> std::sync::Arc<dyn ck_capture::EventSink> {
    std::sync::Arc::new(LazyEvents {
        root: root.to_owned(),
        ready: std::sync::Mutex::new(None),
        warned: std::sync::atomic::AtomicBool::new(false),
    })
}

fn self_test(
    root: &std::path::Path,
    only_if_requested: bool,
    serial: Option<&std::path::Path>,
) -> ExitCode {
    if only_if_requested && !self_test::requested(root) {
        tracing::info!("not a test machine, no self-test report");
        return ExitCode::SUCCESS;
    }
    let mut report = self_test::collect(
        root,
        &self_test::systemctl_state,
        &hub_commands::capture_for,
    );
    // The scratch roots of the tests have no firmware to ask; the event report adds its own copy from the heartbeat.
    if root == std::path::Path::new("/") {
        report
            .checks
            .push(self_test::protection_check(ck_agent_uplink::protection(
                root,
            )));
    }
    let block = ck_selftest::to_serial_block(&report);
    let written = match serial {
        Some(port) => OpenOptions::new()
            .write(true)
            .open(port)
            .and_then(|mut port| port.write_all(block.as_bytes())),
        None => std::io::stdout().write_all(block.as_bytes()),
    };
    if let Err(error) = written {
        tracing::error!("cannot write the self-test report: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// `/etc/hostname` is only read when the machine starts, which is before this runs, so the running
/// machine is told its new name as well.
fn set_running_hostname(name: &str) {
    match std::process::Command::new("hostname").arg(name).status() {
        Ok(status) if status.success() => tracing::info!("computer name set to {name}"),
        Ok(status) => tracing::warn!("could not set the computer name ({status})"),
        Err(error) => tracing::warn!("could not set the computer name: {error}"),
    }
}

fn upload_recordings(root: &std::path::Path) -> ExitCode {
    let uplink = match Uplink::load(root) {
        Ok(uplink) => uplink,
        Err(ck_agent_uplink::Error::NoSettings) => return ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("cannot read recording settings: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = uplink.upload_evidence() {
        tracing::warn!("evidence upload will retry later: {error}");
    }
    match uplink.upload_recordings() {
        Ok(sent) => {
            if sent > 0 {
                tracing::info!(sent, "recordings confirmed by the Hub");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::warn!("recording upload or retention will retry later: {error}");
            ExitCode::FAILURE
        }
    }
}

fn encrypt_recording(recipient: &str) -> ExitCode {
    match ck_agent_uplink::encrypt_recording(
        recipient,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("cannot encrypt recording: {error}");
            ExitCode::FAILURE
        }
    }
}

fn uplink(root: &std::path::Path, once: bool) -> ExitCode {
    let uplink = match Uplink::load(root) {
        Ok(uplink) => uplink,
        // An unconfigured stick has nothing to report; stopping quietly keeps the service from
        // being restarted again and again.
        Err(error @ ck_agent_uplink::Error::NoSettings) => {
            tracing::info!("not reporting: {error}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            tracing::error!("cannot start reporting: {error}");
            return ExitCode::FAILURE;
        }
    };
    let window = uplink.contest_window();
    let countdown = countdown::Display::new(root, window, once);
    let Some(url) = uplink.url() else {
        tracing::info!("the settings name no server, so nothing is reported");
        while !once && window.is_some() {
            std::thread::park();
        }
        return ExitCode::SUCCESS;
    };
    report_uplink(root, once, uplink, &url, countdown)
}

#[allow(clippy::too_many_lines)] // A report round orders the session, heartbeat, commands and events.
fn report_uplink(
    root: &std::path::Path,
    once: bool,
    mut uplink: Uplink,
    url: &str,
    mut countdown: countdown::Display<'_>,
) -> ExitCode {
    tracing::info!(%url, "reporting to the Hub");
    let queue = match Queue::open_system(root) {
        Ok(queue) => Some(std::sync::Arc::new(queue)),
        Err(error) => {
            tracing::warn!("events cannot be queued, only heartbeats are sent: {error}");
            None
        }
    };

    report_boot(root, queue.as_deref(), &uplink);
    let self_tests = queue.as_ref().and_then(|queue| {
        self_test::Scheduler::new(root, queue, uplink.identity(), uplink.contest_window())
    });
    let executor = hub_commands::SystemExecutor {
        self_tests: self_tests.as_ref(),
        frames: None,
    };
    let mut connectivity =
        connectivity::Collector::new(root, watch_in_background(root, &uplink, once));
    if !enrolled(&uplink, once) {
        return ExitCode::FAILURE;
    }

    let mut failing = false;
    // Rounds in a row in which neither the heartbeat nor any event got through.
    let mut stuck = 0_u32;
    let mut notice = offline::Notice::default();
    let mut device_reports = devices::Reporter::default();
    let mut fallback = fallback::Monitor::default();
    let fallback_queue = queue
        .as_deref()
        .filter(|_| fallback_actions::supported(root));
    loop {
        if let Some(queue) = fallback_queue {
            uplink.set_fallback_proxy(fallback.close_at_deadline(
                queue,
                &uplink,
                uplink.contest_window(),
                countdown.offset_ms(),
            ));
        }
        if let Err(error) =
            uplink.maintain_session(queue.as_deref(), now(), std::time::Instant::now())
        {
            tracing::warn!("the stick session will retry: {error}");
        }
        let running = self_test::systemctl_state("ck-recorder").active == "active";
        let recorder = recorder_state(root, uplink.recording_mode(), running);
        let mut heartbeat = uplink.heartbeat_with_queue(now(), recorder, queue.as_deref());
        heartbeat.connectivity = Some(connectivity.collect());
        heartbeat.clock_offset_ms = countdown.offset_ms();
        heartbeat.battery = battery::read(root);
        if queue.is_some() {
            heartbeat
                .capabilities
                .push(ck_protocol::capability::COUNTDOWN.to_owned());
        }
        // The digest is only sent with the means to report the inventory it stands for.
        if let Some(queue) = &queue {
            heartbeat.devices_sha256 = device_reports.round(root, queue, uplink.identity());
            heartbeat
                .capabilities
                .push(ck_protocol::capability::DEVICES.to_owned());
        }
        if self_tests.is_some() {
            heartbeat
                .capabilities
                .push(ck_protocol::capability::SELF_TEST.to_owned());
        }
        if fallback_queue.is_some() {
            heartbeat
                .capabilities
                .push(ck_protocol::capability::FALLBACK.to_owned());
        }
        if queue.is_some() && ck_agent_uplink::screen_unlock_supported(root) {
            heartbeat
                .capabilities
                .push(ck_protocol::capability::PAUSE.to_owned());
        }
        let sent_at = now();
        let result = uplink.send_heartbeat(url, &heartbeat);
        let received = countdown::midpoint(sent_at, now());
        if let Some(tests) = &self_tests {
            tests.after_heartbeat(result.as_ref().ok(), heartbeat.protection, now());
        }
        // Say it once when reporting starts to fail and once when it works again, not every 15 s.
        match &result {
            Ok(_) if failing => {
                failing = false;
                tracing::info!(seq = heartbeat.seq, "reporting to the Hub again");
            }
            Ok(_) if heartbeat.seq == 1 => tracing::info!("the first heartbeat was accepted"),
            Err(error) if !failing => {
                failing = true;
                tracing::warn!(
                    "the heartbeat failed, trying again, less often while it fails: {error}"
                );
            }
            Ok(_) | Err(_) => {}
        }
        // The Hub's commands come with its answer. They run before the events are sent, so the
        // acknowledgements leave in the same round.
        if let (Ok(reply), Some(queue)) = (&result, &queue)
            && !reply.commands.is_empty()
        {
            // Unsigned Hub time corrects the display only, never command freshness.
            let ran = uplink.process_commands(queue, &reply.commands, now(), &executor);
            tracing::info!(received = reply.commands.len(), ran, "Hub commands handled");
        }
        if let Some(queue) = &queue {
            uplink.end_pause_if_due(queue, &executor, now());
        }
        let window = uplink.contest_window();
        let hub = result.as_ref().ok().and_then(|reply| reply.hub_time);
        countdown.update(window, hub, received);
        if let Some(tests) = &self_tests {
            tests.set_window(window);
        }
        if once && let Some(tests) = &self_tests {
            tests.finish_once();
        }
        let delivered = flush_events(&uplink, queue.as_deref());
        if once {
            return if result.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        let heard = (result.as_ref().err(), delivered, countdown.offset_ms());
        if let Some(queue) = fallback_queue {
            uplink
                .set_fallback_proxy(fallback.after_heartbeat(root, &uplink, queue, window, heard));
        }
        // Events that still get through (after the contest, when heartbeats are refused) keep the pace.
        stuck = if result.is_ok() || delivered {
            0
        } else {
            stuck.saturating_add(1)
        };
        // The notice says reports are saved, which is not so without a queue.
        if queue.is_some() {
            notice.after_round(
                stuck,
                result.as_ref().err(),
                || uplink.hub_up_by_status_page(),
                hub_commands::tell_contestant,
            );
        }
        let wait = uplink.session_wait(std::time::Instant::now(), uplink.wait_after(stuck));
        std::thread::sleep(fallback.wait(wait, window, countdown.offset_ms()));
    }
}

fn flush_events(uplink: &Uplink, queue: Option<&Queue>) -> bool {
    let (Some(queue), Some(url)) = (queue, uplink.events_url()) else {
        return false;
    };
    match uplink.flush(queue, &url) {
        Ok(0) => false,
        Ok(sent) => {
            tracing::info!(sent, "events delivered to the Hub");
            true
        }
        Err(error) => {
            tracing::warn!("events are waiting, the Hub did not take them: {error}");
            false
        }
    }
}

/// First in the chain of this boot, before the watchers queue anything of their own.
// shortcut: ck-capture is another process and may queue a network report first; the Hub does not need
// the Boot event to be sequence 1.
fn report_boot(root: &std::path::Path, queue: Option<&Queue>, uplink: &Uplink) {
    let Some(queue) = queue else { return };
    let (stick, boot_id) = uplink.identity();
    if let Some(event) = ck_agent_uplink::report_boot(root, queue, stick, boot_id, now()) {
        tracing::info!(seq = event.seq, "boot reported");
    }
}

/// Claims the stick's enrolment, trying again until the Hub takes it; one try with `once`. Nothing is reported before it,
/// but a message can already be written: the queue keeps it.
fn enrolled(uplink: &Uplink, once: bool) -> bool {
    while let Err(error) = uplink.claim_enrolment() {
        tracing::warn!("the stick could not enrol: {error}");
        if once {
            return false;
        }
        std::thread::sleep(ENROLMENT_RETRY);
    }
    true
}

/// The primary group of the `contestant` account, the only group allowed to use the messages socket.
#[cfg(unix)]
fn contestant_group(root: &std::path::Path) -> Option<u32> {
    let passwd = std::fs::read_to_string(root.join("etc/passwd")).ok()?;
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next() == Some("contestant")).then_some(())?;
        fields.nth(2)?.parse().ok()
    })
}

/// Takes the contestant's messages from the window on this computer. Without it the stick still reports.
fn answer_messages(root: &std::path::Path, uplink: &Uplink) {
    #[cfg(unix)]
    {
        let socket = root.join(MESSAGES_SOCKET);
        if !socket.parent().is_some_and(std::path::Path::is_dir) {
            return;
        }
        let served = Queue::open_system(root)
            .map_err(|e| e.to_string())
            .and_then(|queue| {
                ck_agent_uplink::serve_messages(&socket, contestant_group(root), uplink.desk(queue))
                    .map_err(|e| e.to_string())
            });
        if let Err(error) = served {
            tracing::warn!("the messages window cannot be answered: {error}");
        }
    }
    #[cfg(not(unix))]
    let _ = (root, uplink, MESSAGES_SOCKET);
}

fn enqueue(root: &std::path::Path, kind: &str, payload: &str) -> ExitCode {
    let kind = match kind {
        "login" => ck_protocol::EventKind::Login,
        "submission" => ck_protocol::EventKind::Submission,
        other => {
            tracing::error!("unknown event kind '{other}': use login or submission");
            return ExitCode::FAILURE;
        }
    };
    let payload: serde_json::Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(error) => {
            tracing::error!("the payload is not JSON: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = Uplink::load(root).and_then(|uplink| {
        let queue = Queue::open_system(root)?;
        let (stick, boot) = uplink.identity();
        queue.push(stick, boot, kind, payload, now())
    });
    match result {
        Ok(event) => {
            tracing::info!(seq = event.seq, "event queued");
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::error!("cannot queue the event: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(test, unix))]
mod contestant_group_tests {
    use super::contestant_group;

    #[test]
    fn the_group_comes_from_the_contestant_line_only() {
        let root = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(root.path().join("etc")).expect("etc");
        std::fs::write(
            root.path().join("etc/passwd"),
            "root:x:0:0:r:/root:/bin/bash
xcontestant:x:5:6::/h:/bin/sh
contestant:x:1000:1001::/home/contestant:/bin/bash
",
        )
        .expect("write");
        assert_eq!(contestant_group(root.path()), Some(1001));
        assert_eq!(contestant_group(&root.path().join("none")), None);
    }
}

#[cfg(test)]
mod docs_note_tests {
    use super::*;

    #[test]
    fn a_failed_documentation_library_is_left_for_the_desktop_to_show() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        note_docs_failure(&Root::new(dir.path()), "no space left");
        let text =
            std::fs::read_to_string(dir.path().join("run/ck/settings-refused")).expect("note");
        assert!(text.contains("documentation") && text.contains("no space left"));
    }
}

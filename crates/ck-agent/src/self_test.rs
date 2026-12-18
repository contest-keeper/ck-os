//! `ck-agent self-test`: looks at the machine after boot and reports what the agent applied.
//!
//! The report is built from the system's own files, not from the settings file the agent read, so
//! it shows what is really on the machine.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ck_agent_config::read_trimmed;
use ck_agent_uplink::Queue;
use ck_protocol::event::MAX_CHECK_NAME_LENGTH;
use ck_protocol::{
    Check, ContestWindow, EventKind, HeartbeatReply, Protection, SelfTestReport, SelfTestTrigger,
    StickId, Timestamp,
};
use ck_selftest::{Applied, Report, UnitState};

use crate::devices::Inventory;
use crate::{QUEUE_FOLDER, hub_commands, now};

/// The services the VM test cares about.
const UNITS: [&str; 6] = [
    "ck-config",
    "ck-recorder",
    "ck-uplink",
    "ck-netlock",
    "squid",
    "ck-capture",
];

/// A test machine asks for the report with this OEM string, which QEMU can set with
/// `-smbios type=11,value=ck-selftest=1`. A real stick never has it.
const REQUEST: &str = "ck-selftest=1";

pub fn requested(root: &Path) -> bool {
    oem_string_present(root, REQUEST)
}

/// Whether the machine was started with this OEM string (`-smbios type=11,value=...` in QEMU).
pub fn oem_string_present(root: &Path, wanted: &str) -> bool {
    let Ok(entries) = fs::read_dir(root.join("sys/firmware/dmi/entries")) else {
        return false;
    };
    for entry in entries.flatten() {
        // Table type 11 holds the OEM strings.
        if !entry.file_name().to_string_lossy().starts_with("11-") {
            continue;
        }
        if let Ok(raw) = fs::read(entry.path().join("raw"))
            && oem_strings(&raw).any(|string| string == wanted.as_bytes())
        {
            return true;
        }
    }
    false
}

/// The strings of a type 11 table: after the formatted part (its length is the second byte) come
/// NUL separated strings. Whole strings are compared, so `ck-observe=10` is not `ck-observe=1`.
fn oem_strings(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    let formatted = raw.get(1).map_or(raw.len(), |len| usize::from(*len));
    raw.get(formatted..).unwrap_or_default().split(|b| *b == 0)
}

/// Runs a program for at most that many seconds and returns what it printed.
pub type Runner<'a> = &'a dyn Fn(u64, &str, &[&str]) -> Result<String, String>;

pub fn collect(root: &Path, unit_state: &dyn Fn(&str) -> UnitState, run: Runner) -> Report {
    let units: Vec<UnitState> = UNITS.iter().map(|unit| unit_state(unit)).collect();
    // Only the real machine has compilers, judges and units to try; a scratch root has none of them.
    let checks = if root == Path::new("/") {
        checks(root, run, &units)
    } else {
        Vec::new()
    };
    Report {
        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
        uptime_seconds: uptime(root),
        applied: applied(root),
        units,
        checks,
    }
}

const BOOT_MARKER: &str = "self-test-boot";
const SCHEDULE_MARKER: &str = "self-test-schedule";
const COMMAND_MARKER: &str = "self-test-command";
const REQUEST_MARKER: &str = "self-test-request";
const COMMAND_INTERVAL: time::Duration = time::Duration::minutes(5);
const SCHEDULE_LEAD: time::Duration = time::Duration::minutes(10);
/// The recorder, the desktop units and the proxy need this long after boot, or a boot report shows false failures.
const BOOT_SETTLE_S: f64 = 120.0;

/// Schedules one report at a time without making heartbeats wait for the compilers.
pub struct Scheduler {
    root: PathBuf,
    queue: Arc<Queue>,
    stick: StickId,
    boot: String,
    window: std::cell::Cell<Option<ContestWindow>>,
    worker: RefCell<Option<JoinHandle<()>>>,
    health: RefCell<HubChecks>,
}

#[derive(Clone, Default)]
struct HubChecks {
    reply_at: Option<Instant>,
    clock_offset_ms: Option<i64>,
    protection: Option<Protection>,
}

impl Scheduler {
    pub fn new(
        root: &Path,
        queue: &Arc<Queue>,
        (stick, boot): (&StickId, &str),
        window: Option<ContestWindow>,
    ) -> Option<Self> {
        // A report must belong to a real boot before we can advertise the command.
        ck_protocol::is_valid_boot_id(boot).then(|| Self {
            root: root.to_owned(),
            queue: Arc::clone(queue),
            stick: stick.clone(),
            boot: boot.to_owned(),
            window: std::cell::Cell::new(window),
            worker: RefCell::new(None),
            health: RefCell::new(HubChecks::default()),
        })
    }

    pub fn set_window(&self, window: Option<ContestWindow>) {
        self.window.set(window);
    }

    pub fn after_heartbeat(
        &self,
        reply: Option<&HeartbeatReply>,
        protection: Option<Protection>,
        at: Timestamp,
    ) {
        {
            let mut health = self.health.borrow_mut();
            if let Some(reply) = reply {
                health.reply_at = Some(Instant::now());
                health.clock_offset_ms = reply.hub_time.and_then(|hub| {
                    let offset = at.as_offset_date_time() - hub.as_offset_date_time();
                    i64::try_from(offset.whole_milliseconds()).ok()
                });
            }
            health.protection = protection;
        }
        if let Err(error) = self.start_due(at) {
            tracing::warn!("the self-test could not start: {error}");
        }
    }

    pub fn request(&self, at: Timestamp) -> Result<(), String> {
        let last = fs::read_to_string(self.marker(COMMAND_MARKER))
            .ok()
            .and_then(|text| text.parse::<Timestamp>().ok());
        // The compilers must not take the contestant's CPU while they code.
        if self.in_window(at) {
            return Err("a self-test cannot run during the contest".to_owned());
        }
        // A burst of commands must not keep compilers busy through the contest.
        // A saved time in the future (the clock was ahead) is expired, or every command would be
        // refused until the clock catches up.
        let request = self.marker(REQUEST_MARKER);
        if request.exists()
            || last.is_some_and(|last| {
                let since = at.as_offset_date_time() - last.as_offset_date_time();
                !since.is_negative() && since < COMMAND_INTERVAL
            })
        {
            return Err("a command self-test may run only once in five minutes".to_owned());
        }
        write_marker(&request, "")
            .and_then(|()| self.start_due(at))
            .map_err(|error| format!("the command self-test could not start: {error}"))
    }

    fn start_due(&self, at: Timestamp) -> io::Result<()> {
        let mut worker = self.worker.borrow_mut();
        if worker.as_ref().is_some_and(|job| !job.is_finished()) {
            return Ok(());
        }
        // A restart in the middle of a contest must not start the compilers: the request and the
        // boot marker stay until the window is over.
        if self.in_window(at) {
            return Ok(());
        }
        let request = self.marker(REQUEST_MARKER);
        let (trigger, marker) = if request.try_exists()? {
            // Keep a request received during another test through a restart, then record its actual start.
            write_marker(&request, &at.to_string())?;
            fs::rename(request, self.marker(COMMAND_MARKER))?;
            (SelfTestTrigger::Command, None)
        } else if !self.marked(BOOT_MARKER, &self.boot)
            && uptime_known(&self.root).is_none_or(|up| up >= BOOT_SETTLE_S)
        {
            (
                SelfTestTrigger::Boot,
                Some((self.marker(BOOT_MARKER), self.boot.clone())),
            )
        } else if let Some(window) = self.window.get()
            && let hub_now = self.hub_time(at)
            && hub_now < window.start
            && window.start.as_offset_date_time() - hub_now.as_offset_date_time() <= SCHEDULE_LEAD
            && !self.marked(SCHEDULE_MARKER, &window.start.to_string())
        {
            (
                SelfTestTrigger::Schedule,
                Some((self.marker(SCHEDULE_MARKER), window.start.to_string())),
            )
        } else {
            return Ok(());
        };
        // Recorded before the worker starts, so a report that cannot be queued is not retried
        // (and the compilers not run again) on every heartbeat.
        if let Some((path, value)) = &marker {
            write_marker(path, value)?;
        }
        let root = self.root.clone();
        let queue = Arc::clone(&self.queue);
        let stick = self.stick.clone();
        let boot = self.boot.clone();
        let health = self.health.borrow().clone();
        *worker = Some(
            thread::Builder::new()
                .name("self-test".to_owned())
                .spawn(move || {
                    let inventory = crate::devices::collect(&root, &stick);
                    let report = event_report(&root, trigger, &health, &inventory);
                    let payload =
                        serde_json::to_value(report).expect("a self-test always serializes");
                    if let Err(error) =
                        queue.push(&stick, &boot, EventKind::SelfTest, payload, now())
                    {
                        tracing::warn!("the self-test report cannot be queued: {error}");
                    }
                    crate::devices::report(
                        &queue,
                        (&stick, &boot),
                        inventory,
                        ck_protocol::DeviceTrigger::SelfTest,
                    );
                })?,
        );
        Ok(())
    }

    pub fn finish_once(&self) {
        self.wait();
        if self.marker(REQUEST_MARKER).exists() {
            if let Err(error) = self.start_due(now()) {
                tracing::warn!("the command self-test could not start: {error}");
            }
            self.wait();
        }
    }

    fn wait(&self) {
        if let Some(worker) = self.worker.borrow_mut().take() {
            let _ = worker.join();
        }
    }

    /// The Hub's clock when it is known. It is unsigned, so callers also check the local clock.
    fn hub_time(&self, at: Timestamp) -> Timestamp {
        let offset = self.health.borrow().clock_offset_ms.unwrap_or(0);
        Timestamp::from(at.as_offset_date_time() - time::Duration::milliseconds(offset))
    }

    /// True when either clock says the contest is running: a wrong stick clock or a wrong Hub
    /// time must not let the compilers start in the middle of it.
    fn in_window(&self, at: Timestamp) -> bool {
        self.window.get().is_some_and(|window| {
            [at, self.hub_time(at)]
                .iter()
                .any(|time| window.start <= *time && *time < window.end)
        })
    }

    fn marker(&self, name: &str) -> PathBuf {
        self.root.join(QUEUE_FOLDER).join(name)
    }

    fn marked(&self, name: &str, value: &str) -> bool {
        fs::read_to_string(self.marker(name)).is_ok_and(|saved| saved == value)
    }
}

fn write_marker(path: &Path, text: &str) -> io::Result<()> {
    ck_agent_uplink::write_atomically(path, text.as_bytes()).map_err(io::Error::other)
}

/// What protects this boot, as the machine itself sees it. The boot tests read it from the serial report because the
/// published image has no kernel console to show "Secure boot enabled".
pub fn protection_check(protection: Protection) -> Check {
    Check {
        name: "protection".to_owned(),
        ok: true,
        detail: Some(format!(
            "{:?}, secure boot {}, verity {}, signed UKI {}",
            protection.boot_mode, protection.secure_boot, protection.verity, protection.signed_uki
        )),
        duration_ms: 0,
    }
}

fn event_report(
    root: &Path,
    trigger: SelfTestTrigger,
    health: &HubChecks,
    inventory: &Inventory,
) -> SelfTestReport {
    let hub_fresh = health
        .reply_at
        .is_some_and(|at| at.elapsed() < Duration::from_secs(60));
    let mut checks = collect(root, &systemctl_state, &hub_commands::capture_for).checks;
    checks.push(timed("devices.policy".to_owned(), || {
        devices_policy(inventory)
    }));
    checks.push(timed("hub".to_owned(), || {
        if hub_fresh {
            Ok(())
        } else {
            Err("no heartbeat reply in the last minute".to_owned())
        }
    }));
    if let Some(offset) = health.clock_offset_ms {
        checks.push(timed("clock".to_owned(), || {
            if offset.unsigned_abs() < 120_000 {
                Ok(())
            } else {
                Err(format!("clock differs from the Hub by {offset} ms"))
            }
        }));
    }
    if let Some(protection) = health.protection {
        checks.push(protection_check(protection));
    }
    SelfTestReport {
        trigger,
        checks: checks_for_wire(checks),
    }
}

/// The configured USB storage and Bluetooth controls are in force (the inventory itself goes in the `devices` event).
fn devices_policy(inventory: &Inventory) -> Result<(), String> {
    if inventory.unapplied.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "configured but not applied: {}",
            inventory.unapplied.join(", ")
        ))
    }
}

fn checks_for_wire(mut checks: Vec<Check>) -> Vec<Check> {
    for check in &mut checks {
        if check.is_valid() {
            continue;
        }
        let mut name: String = check
            .name
            .bytes()
            .map(|byte| match byte.to_ascii_lowercase() {
                byte @ (b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-') => char::from(byte),
                _ => '-',
            })
            .collect();
        if name.len() > MAX_CHECK_NAME_LENGTH {
            // Preserve a distinction between long judge names with the same prefix.
            let hash = ck_crypto::sha256_hex(check.name.as_bytes());
            name.truncate(MAX_CHECK_NAME_LENGTH - 9);
            name.push('-');
            name.push_str(&hash[..8]);
        }
        if name.is_empty() {
            name.push_str("check");
        }
        check.name = name;
        if !check.is_valid() {
            check.detail = None;
        }
    }
    checks
}

/// The root-only helper that compiles and runs one language's hello-world as `ck-selftest`.
const LANG_HELPER: &str = "/usr/local/sbin/ck-selftest-lang";
/// What the helper prints when the program ran and printed the expected line.
const LANG_OK: &str = "ck-selftest-ok";
/// Each language and its time limit in seconds; Kotlin's compiler is slow.
const LANGUAGES: [(&str, u64); 5] = [
    ("c", 20),
    ("cpp", 20),
    ("java", 20),
    ("python3", 20),
    ("kotlin", 60),
];
const IDES: [(&str, &str); 3] = [
    ("vscodium", "codium"),
    ("codeblocks", "codeblocks"),
    ("geany", "geany"),
];
/// A unit that restarted this often since boot is crash looping.
const MAX_RESTARTS: u64 = 3;
/// The recorder's own minimum (`MIN_FREE_MB` in ck-recorder).
const MIN_FREE_BYTES: u64 = 1500 * 1024 * 1024;
const PROXY: &str = "http://127.0.0.1:3128";
/// Keeps the list within the protocol's 64 checks.
const MAX_JUDGE_CHECKS: usize = 20;

/// The checks of the plan's 4a that the agent can make by itself. `hub` and `clock` need the uplink's
/// last reply and `protection` comes from W2a: they are added where the report is sent (step 4.4).
fn checks(root: &Path, run: Runner, units: &[UnitState]) -> Vec<Check> {
    let mut checks = Vec::new();
    for (lang, seconds) in LANGUAGES {
        checks.push(timed(format!("lang.{lang}"), || {
            let out = run(seconds, LANG_HELPER, &[lang])?;
            if out.trim() == LANG_OK {
                Ok(())
            } else {
                Err("the program did not print the expected line".to_owned())
            }
        }));
    }
    for (name, program) in IDES {
        checks.push(timed(format!("ide.{name}"), || {
            run(5, program, &["--version"]).map(|_| ())
        }));
    }
    for unit in units {
        checks.push(timed(format!("unit.{}", unit.name), || {
            if unit.active != "active" {
                return Err(format!("the unit is {}", unit.active));
            }
            let restarts = run(
                1,
                "systemctl",
                &["show", "-p", "NRestarts", "--value", &unit.name],
            )?;
            match restarts.trim().parse::<u64>() {
                Ok(n) if n < MAX_RESTARTS => Ok(()),
                Ok(n) => Err(format!("restarted {n} times")),
                Err(_) => Err("the restart count cannot be read".to_owned()),
            }
        }));
    }
    for site in allowed_domains(root).into_iter().take(MAX_JUDGE_CHECKS) {
        checks.push(timed(format!("proxy.judge.{site}"), || {
            judge_answers(run, &site)
        }));
    }
    checks.push(timed("recorder".to_owned(), || recorder_is_recording(root)));
    checks.push(timed("disk".to_owned(), || enough_disk(run)));
    checks
}

fn timed(name: String, check: impl FnOnce() -> Result<(), String>) -> Check {
    let start = Instant::now();
    let result = check();
    Check {
        name,
        ok: result.is_ok(),
        // One line of at most 200 characters, as the protocol wants.
        detail: result.err().map(|text| {
            text.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(200)
                .collect()
        }),
        duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
    }
}

/// A HEAD request through the proxy from the network slice, with a header the capture ignores.
fn judge_answers(run: Runner, site: &str) -> Result<(), String> {
    let url = format!("https://{site}/");
    let mut args = vec!["--quiet", "--wait", "--pipe", "--slice=cknet.slice", "curl"];
    args.extend(judge_probe_args(&url, "%{http_code}"));
    let code = run(8, "systemd-run", &args)?;
    match code.trim().chars().next() {
        Some('2' | '3') => Ok(()),
        _ => Err(format!("the answer was {}", code.trim())),
    }
}

pub(crate) fn judge_probe_args<'a>(url: &'a str, write_out: &'a str) -> [&'a str; 15] {
    [
        "-s",
        "-I",
        "-o",
        "/dev/null",
        "-w",
        write_out,
        "-x",
        PROXY,
        "--noproxy",
        "",
        "-H",
        "X-CK-Selftest: 1",
        "--max-time",
        "5",
        url,
    ]
}

fn recorder_is_recording(root: &Path) -> Result<(), String> {
    if recording_mode(root).as_deref() == Some("off") {
        return Ok(());
    }
    match read_trimmed(root, "run/ck-recorder/state").as_deref() {
        Some("recording") => Ok(()),
        other => Err(format!("the recorder is {}", other.unwrap_or("unknown"))),
    }
}

fn enough_disk(run: Runner) -> Result<(), String> {
    // Free blocks and block size, the same count the recorder makes.
    let out = run(2, "stat", &["-f", "-c", "%f %S", "/var/lib/ck/recordings"])?;
    let mut numbers = out.split_whitespace().map(str::parse::<u64>);
    match (numbers.next(), numbers.next()) {
        (Some(Ok(blocks)), Some(Ok(size))) if blocks.saturating_mul(size) >= MIN_FREE_BYTES => {
            Ok(())
        }
        (Some(Ok(_)), Some(Ok(_))) => Err("less free space than the recorder needs".to_owned()),
        _ => Err("the free space cannot be read".to_owned()),
    }
}

/// Asks systemd about a service. A machine without systemd answers "unknown".
pub fn systemctl_state(unit: &str) -> UnitState {
    UnitState {
        name: unit.to_owned(),
        active: systemctl("is-active", unit),
        enabled: systemctl("is-enabled", unit),
    }
}

fn systemctl(question: &str, unit: &str) -> String {
    // The answer is on stdout even when the exit code says "no", for example "inactive".
    match Command::new("systemctl").args([question, unit]).output() {
        Ok(output) => {
            let answer = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if answer.is_empty() {
                "unknown".to_owned()
            } else {
                answer
            }
        }
        Err(_) => "unknown".to_owned(),
    }
}

fn uptime_known(root: &Path) -> Option<f64> {
    read_trimmed(root, "proc/uptime").and_then(|text| text.split_whitespace().next()?.parse().ok())
}

fn uptime(root: &Path) -> f64 {
    uptime_known(root).unwrap_or(0.0)
}

fn applied(root: &Path) -> Applied {
    let config = fs::read(root.join("etc/ck/config.json")).ok();
    let stored_hash = read_trimmed(root, "etc/ck/config.sha256");
    let hash_matches = match (&config, &stored_hash) {
        (Some(bytes), Some(stored)) => ck_crypto::sha256_hex(bytes) == *stored,
        _ => false,
    };
    let stick_id = config
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .and_then(|json| json.get("stick_id")?.as_str().map(str::to_owned));

    let (firefox_bookmarks, firefox_home_page) = firefox(root);
    Applied {
        stick_id,
        team: read_trimmed(root, "etc/ck/team"),
        site: read_trimmed(root, "etc/ck/site"),
        recording_mode: recording_mode(root),
        allowed_domains: allowed_domains(root),
        config_hash_matches: hash_matches,
        computer_name: read_trimmed(root, "etc/hostname"),
        running_hostname: read_trimmed(root, "proc/sys/kernel/hostname"),
        firefox_bookmarks,
        firefox_home_page,
        welcome_text: read_trimmed(root, "etc/ck/welcome.txt"),
        wallpaper_is_team_wallpaper: wallpaper_matches(root),
        bluetooth_block_requested: root.join("etc/ck/block-bluetooth").exists(),
        bluetooth_blocked: bluetooth_blocked(root),
        usb_storage_block_requested: root.join("etc/ck/block-usb-storage").exists(),
        usb_storage_blocked: ck_agent_config::usb_storage_blocked(&ck_agent_config::Root::new(
            root,
        )),
        wifi_ssid: wifi_ssid(root),
        wifi_profile_private: wifi_profile_private(root),
        netlock_enforcing: netlock_enforcing(root),
    }
}

/// Asks the kernel for the lock's rules. A unit that says "active" only says the loader ran: a later
/// `flush ruleset` would leave it active with no rules. Only on the real machine, never in a scratch root.
fn netlock_enforcing(root: &Path) -> Option<bool> {
    if root != Path::new("/") {
        return None;
    }
    let output = Command::new("nft")
        .args(["list", "table", "inet", "ck_netlock"])
        .output()
        .ok()?;
    // A missing table is an answer too: the lock is not there.
    Some(output.status.success() && lock_drops_by_default(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether the listed table drops by default in the input chain and in the output chain (each one, not two
/// anywhere), and the output chain lets the network slice out.
fn lock_drops_by_default(listing: &str) -> bool {
    let chain = |name: &str| {
        let start = listing.find(&format!("chain {name} {{"))?;
        let rest = &listing[start + 1..];
        Some(&rest[..rest.find("chain ").unwrap_or(rest.len())])
    };
    match (chain("output"), chain("input")) {
        (Some(output), Some(input)) => {
            output.contains("policy drop;")
                && output.contains("cknet.slice")
                && input.contains("policy drop;")
        }
        _ => false,
    }
}

/// Whether every Bluetooth radio is blocked, from the kernel's own files. A radio is blocked when
/// its `soft` or `hard` switch is 1. `None` when there is no Bluetooth radio.
pub fn bluetooth_blocked(root: &Path) -> Option<bool> {
    let entries = fs::read_dir(root.join("sys/class/rfkill")).ok()?;
    let mut found = false;
    let mut all_blocked = true;
    for entry in entries.flatten() {
        let folder = entry.path();
        let kind = fs::read_to_string(folder.join("type")).unwrap_or_default();
        if kind.trim() != "bluetooth" {
            continue;
        }
        found = true;
        let on = |name: &str| fs::read_to_string(folder.join(name)).is_ok_and(|v| v.trim() == "1");
        if !(on("soft") || on("hard")) {
            all_blocked = false;
        }
    }
    found.then_some(all_blocked)
}

const WIFI_CONNECTION: &str = "etc/NetworkManager/system-connections/ck-wifi.nmconnection";

/// The `ssid=` line of the connection file. Only that line is looked at: the file also holds the
/// password, which the report must never carry.
fn wifi_ssid(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join(WIFI_CONNECTION)).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("ssid="))
        .map(keyfile_unescape)
}

/// Undoes what the writer in ck-agent-config does: `\\` is a backslash, `\s` a space.
fn keyfile_unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(unix)]
fn wifi_profile_private(root: &Path) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(root.join(WIFI_CONNECTION))
        .ok()?
        .permissions()
        .mode();
    // No group or other permission bits: the low six bits are all zero.
    Some(mode.trailing_zeros() >= 6)
}

fn recording_mode(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("etc/ck/recording.conf")).ok()?;
    for line in text.lines() {
        if let Some(mode) = line.strip_prefix("MODE=") {
            return Some(mode.trim().to_owned());
        }
    }
    None
}

pub(crate) fn allowed_domains(root: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(root.join("etc/squid/acl_allowed_domains.txt")) else {
        return Vec::new();
    };
    let mut sites = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            sites.push(line.trim_start_matches('.').to_owned());
        }
    }
    sites
}

/// The bookmark titles and home page the browser shows: from the Firefox policies, or on a Chromium
/// image the home page from the image's `20-ck-branding.json` and the titles from the profile template.
fn firefox(root: &Path) -> (Vec<String>, Option<String>) {
    let chromium = root.join("etc/chromium/policies/managed/20-ck-branding.json");
    if let Some(json) = fs::read_to_string(chromium)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    {
        let bar = fs::read_to_string(root.join("etc/skel/.config/chromium/Default/Bookmarks"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        let titles = bar
            .as_ref()
            .and_then(|json| json["roots"]["bookmark_bar"]["children"].as_array())
            .map_or_else(Vec::new, |list| {
                list.iter()
                    .filter_map(|b| b["name"].as_str().map(str::to_owned))
                    .collect()
            });
        return (titles, json["HomepageLocation"].as_str().map(str::to_owned));
    }
    let text = fs::read_to_string(root.join("usr/lib/firefox/distribution/policies.json")).ok();
    let policies = text
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json.get("policies").cloned());
    let Some(policies) = policies else {
        return (Vec::new(), None);
    };
    let mut titles = Vec::new();
    if let Some(bookmarks) = policies.get("Bookmarks").and_then(|b| b.as_array()) {
        for bookmark in bookmarks {
            if let Some(title) = bookmark.get("Title").and_then(|t| t.as_str()) {
                titles.push(title.to_owned());
            }
        }
    }
    let home = policies
        .get("Homepage")
        .and_then(|h| h.get("URL"))
        .and_then(|u| u.as_str())
        .map(str::to_owned);
    (titles, home)
}

/// Whether the picture the settings name, which is on the config partition, is the team wallpaper the image shows. `None` when the settings name no wallpaper.
fn wallpaper_matches(root: &Path) -> Option<bool> {
    let config = fs::read(root.join("etc/ck/config.json")).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&config).ok()?;
    let name = json.get("branding")?.get("wallpaper")?.as_str()?.to_owned();
    let on_stick = fs::read(root.join("ck-config").join(&name)).ok();
    let shown = fs::read(root.join("etc/ck/team-wallpaper.png")).ok();
    Some(on_stick.is_some() && on_stick == shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chromium_branding_policy_gives_the_bookmarks_and_home_page() {
        let dir = tempfile::tempdir().expect("temp dir");
        let managed = dir.path().join("etc/chromium/policies/managed");
        fs::create_dir_all(&managed).expect("folder");
        fs::write(
            managed.join("20-ck-branding.json"),
            r#"{"HomepageLocation": "https://j.example/"}"#,
        )
        .expect("policy");
        let profile = dir.path().join("etc/skel/.config/chromium/Default");
        fs::create_dir_all(&profile).expect("profile");
        fs::write(
            profile.join("Bookmarks"),
            r#"{"roots": {"bookmark_bar": {"children": [{"name": "Judge", "url": "https://j.example/"}]}}}"#,
        )
        .expect("bookmarks");
        assert_eq!(
            firefox(dir.path()),
            (
                vec!["Judge".to_owned()],
                Some("https://j.example/".to_owned())
            )
        );
    }

    #[test]
    fn a_long_judge_hostname_keeps_its_failed_check_on_the_wire() {
        let dir = scratch_with_domains();
        let label = "a".repeat(63);
        let host = format!("{label}.{label}.{label}.example");
        fs::write(
            dir.path().join("etc/squid/acl_allowed_domains.txt"),
            format!(".{host}\n"),
        )
        .expect("judge hostname");
        let replies = [("systemd-run", host.as_str(), Ok("503"))];
        let serial_checks = checks(dir.path(), &fake(&replies), &[]);
        let original = find(&serial_checks, &format!("proxy.judge.{host}"));
        assert!(!original.ok);
        assert!(!original.is_valid());

        let wire_checks = checks_for_wire(serial_checks);
        let judge = wire_checks
            .iter()
            .find(|check| check.name.starts_with("proxy.judge."))
            .expect("the failed judge check stays visible");
        assert!(judge.is_valid());
        assert!(!judge.ok);
        assert_eq!(judge.detail.as_deref(), Some("the answer was 503"));
    }

    #[test]
    fn runs_the_scheduled_test_once_at_ten_minutes_before_the_contest() {
        let dir = tempfile::tempdir().expect("dir");
        let queue = Arc::new(Queue::open(dir.path().join(QUEUE_FOLDER)).expect("queue"));
        let stick = StickId::parse("stick-1").expect("stick");
        let window = ContestWindow {
            start: "2026-12-09T10:00:00Z".parse().expect("start"),
            end: "2026-12-09T12:00:00Z".parse().expect("end"),
        };
        let make = || {
            Scheduler::new(dir.path(), &queue, (&stick, "boot-1"), Some(window)).expect("scheduler")
        };
        let early = "2026-12-09T09:49:59Z".parse().expect("early");
        let due = "2026-12-09T09:50:00Z".parse().expect("due");
        let first = make();
        first.start_due(early).expect("boot");
        first.wait();
        let next = make();
        next.start_due(early).expect("too early for schedule");
        assert!(next.worker.borrow().is_none());
        next.start_due(due).expect("scheduled test");
        next.wait();
        let last = make();
        last.start_due(due).expect("already ran this window");
        assert!(last.worker.borrow().is_none());

        // Each self-test also reports the devices.
        let events = queue.pending().expect("reports");
        let devices = events.iter().filter(|(_, e)| e.kind == EventKind::Devices);
        assert_eq!(devices.count(), 2);
        let triggers: Vec<_> = events
            .into_iter()
            .filter(|(_, event)| event.kind == EventKind::SelfTest)
            .map(|(_, event)| {
                serde_json::from_value::<SelfTestReport>(event.payload)
                    .expect("report")
                    .trigger
            })
            .collect();
        assert_eq!(triggers, [SelfTestTrigger::Boot, SelfTestTrigger::Schedule]);
    }

    #[test]
    fn the_devices_policy_row_names_the_controls_that_are_not_applied() {
        let mut inventory = Inventory {
            devices: Vec::new(),
            policy_in_force: true,
            unapplied: Vec::new(),
        };
        assert_eq!(devices_policy(&inventory), Ok(()));
        inventory.policy_in_force = false;
        inventory.unapplied = vec!["USB storage", "Bluetooth"];
        let row = timed("devices.policy".to_owned(), || devices_policy(&inventory));
        assert!(!row.ok);
        assert!(row.is_valid());
        assert_eq!(
            row.detail.as_deref(),
            Some("configured but not applied: USB storage, Bluetooth")
        );
    }

    fn scheduler(dir: &Path, window: Option<ContestWindow>) -> Scheduler {
        let queue = Arc::new(Queue::open(dir.join(QUEUE_FOLDER)).expect("queue"));
        let stick = StickId::parse("stick-1").expect("stick");
        Scheduler::new(dir, &queue, (&stick, "boot-1"), window).expect("scheduler")
    }

    fn contest() -> ContestWindow {
        ContestWindow {
            start: "2026-12-09T10:00:00Z".parse().expect("start"),
            end: "2026-12-09T12:00:00Z".parse().expect("end"),
        }
    }

    #[test]
    fn no_test_starts_during_the_contest_and_the_boot_test_waits_for_its_end() {
        let dir = tempfile::tempdir().expect("dir");
        let tests = scheduler(dir.path(), Some(contest()));
        let during = "2026-12-09T11:00:00Z".parse().expect("during");
        tests.start_due(during).expect("restart mid-contest");
        assert!(tests.worker.borrow().is_none());
        assert!(tests.request(during).is_err(), "a command is refused too");
        assert!(!tests.marker(BOOT_MARKER).exists());
        tests
            .start_due("2026-12-09T12:00:00Z".parse().expect("end"))
            .expect("after the end");
        assert!(tests.worker.borrow().is_some());
        tests.wait();
    }

    #[test]
    fn a_hub_clock_inside_the_contest_also_holds_the_test_back() {
        let dir = tempfile::tempdir().expect("dir");
        let tests = scheduler(dir.path(), Some(contest()));
        // The stick clock is 2 hours behind the Hub: local 09:00, Hub 11:00.
        tests.health.borrow_mut().clock_offset_ms = Some(-2 * 3_600_000);
        tests
            .start_due("2026-12-09T09:00:00Z".parse().expect("local"))
            .expect("start");
        assert!(tests.worker.borrow().is_none());
    }

    #[test]
    fn a_report_that_cannot_be_queued_is_not_retried_on_every_heartbeat() {
        let dir = tempfile::tempdir().expect("dir");
        let tests = scheduler(dir.path(), None);
        for n in 0..ck_agent_uplink::MAX_PENDING {
            fs::write(
                dir.path()
                    .join(QUEUE_FOLDER)
                    .join(format!("event-{n:012}.json")),
                b"{}",
            )
            .expect("fill");
        }
        let at = "2026-12-09T09:00:00Z".parse().expect("at");
        tests.start_due(at).expect("first try");
        tests.wait();
        tests.start_due(at).expect("second heartbeat");
        assert!(
            tests.worker.borrow().is_none(),
            "the failed boot test must not run again"
        );
    }

    #[test]
    fn a_command_time_in_the_future_does_not_block_commands() {
        let dir = tempfile::tempdir().expect("dir");
        let tests = scheduler(dir.path(), None);
        let at: Timestamp = "2026-12-09T09:00:00Z".parse().expect("at");
        write_marker(
            &tests.marker(COMMAND_MARKER),
            &"2026-12-10T09:00:00Z"
                .parse::<Timestamp>()
                .expect("later")
                .to_string(),
        )
        .expect("marker");
        tests.request(at).expect("the saved time is in the future");
        tests.wait();
    }

    #[test]
    fn the_boot_test_waits_until_the_machine_has_settled() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir_all(dir.path().join("proc")).expect("proc");
        fs::write(dir.path().join("proc/uptime"), "30.5 100.0\n").expect("uptime");
        let tests = scheduler(dir.path(), None);
        let at = "2026-12-09T09:00:00Z".parse().expect("at");
        tests.start_due(at).expect("too early");
        assert!(tests.worker.borrow().is_none());
        assert!(!tests.marker(BOOT_MARKER).exists());
        fs::write(dir.path().join("proc/uptime"), "121.0 100.0\n").expect("uptime");
        tests.start_due(at).expect("settled");
        assert!(tests.worker.borrow().is_some());
        tests.wait();
    }

    /// A runner that answers from a list of (program, argument) -> answer.
    fn fake<'a>(
        answers: &'a [(&'a str, &'a str, Result<&'a str, &'a str>)],
    ) -> impl Fn(u64, &str, &[&str]) -> Result<String, String> + 'a {
        move |_, program, args| {
            let joined = args.join(" ");
            answers
                .iter()
                .find(|(p, a, _)| *p == program && joined.contains(a))
                .map_or(Err(format!("{program} is not here")), |(_, _, answer)| {
                    answer.map(str::to_owned).map_err(str::to_owned)
                })
        }
    }

    fn scratch_with_domains() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        let squid = dir.path().join("etc/squid");
        fs::create_dir_all(&squid).expect("squid");
        fs::write(squid.join("acl_allowed_domains.txt"), ".judge.example\n").expect("acl");
        dir
    }

    #[test]
    fn the_protection_check_says_what_the_boot_tests_look_for() {
        let check = protection_check(Protection {
            secure_boot: true,
            verity: true,
            ..Protection::default()
        });
        let detail = check.detail.expect("detail");
        assert!(detail.contains("secure boot true, verity true, signed UKI false"));
    }

    fn find<'a>(checks: &'a [Check], name: &str) -> &'a Check {
        checks.iter().find(|c| c.name == name).expect(name)
    }

    #[test]
    fn each_check_reports_from_what_its_program_says() {
        let dir = scratch_with_domains();
        fs::create_dir_all(dir.path().join("run/ck-recorder")).expect("run");
        fs::write(dir.path().join("run/ck-recorder/state"), "recording\n").expect("state");
        let run = fake(&[
            (
                "/usr/local/sbin/ck-selftest-lang",
                "kotlin",
                Err("ended with 124"),
            ),
            (
                "/usr/local/sbin/ck-selftest-lang",
                "java",
                Ok("something else"),
            ),
            (
                "/usr/local/sbin/ck-selftest-lang",
                "",
                Ok("ck-selftest-ok\n"),
            ),
            ("codium", "--version", Ok("1.0")),
            ("geany", "--version", Ok("2.0")),
            ("systemctl", "ck-uplink", Ok("5\n")),
            ("systemctl", "", Ok("0\n")),
            ("systemd-run", "", Ok("200")),
            ("stat", "", Ok("1000000 4096\n")),
        ]);
        let units = ["ck-config", "ck-uplink"].map(|name| UnitState {
            name: name.to_owned(),
            active: "active".to_owned(),
            enabled: "enabled".to_owned(),
        });
        let checks = checks(dir.path(), &run, &units);

        assert!(find(&checks, "lang.c").ok);
        assert!(!find(&checks, "lang.kotlin").ok);
        assert!(!find(&checks, "lang.java").ok);
        assert!(find(&checks, "ide.vscodium").ok);
        // The fake has no codeblocks: a missing program is a failed check, never a skipped one.
        assert!(!find(&checks, "ide.codeblocks").ok);
        assert!(find(&checks, "unit.ck-config").ok);
        assert_eq!(
            find(&checks, "unit.ck-uplink").detail.as_deref(),
            Some("restarted 5 times")
        );
        assert!(find(&checks, "proxy.judge.judge.example").ok);
        assert!(find(&checks, "recorder").ok);
        assert!(find(&checks, "disk").ok);
        assert!(checks.iter().all(Check::is_valid), "{checks:?}");
    }

    #[test]
    fn a_stopped_unit_a_blocked_judge_a_full_disk_and_a_silent_recorder_fail() {
        let dir = scratch_with_domains();
        let run = fake(&[
            ("systemd-run", "", Ok("403")),
            ("stat", "", Ok("10 4096\n")),
        ]);
        let units = [UnitState {
            name: "squid".to_owned(),
            active: "failed".to_owned(),
            enabled: "enabled".to_owned(),
        }];
        let checks = checks(dir.path(), &run, &units);
        for name in [
            "unit.squid",
            "proxy.judge.judge.example",
            "recorder",
            "disk",
        ] {
            assert!(!find(&checks, name).ok, "{name}");
        }
    }

    fn radio(root: &Path, name: &str, kind: &str, soft: &str, hard: &str) {
        let folder = root.join("sys/class/rfkill").join(name);
        fs::create_dir_all(&folder).expect("folder");
        fs::write(
            folder.join("type"),
            format!(
                "{kind}
"
            ),
        )
        .expect("type");
        fs::write(
            folder.join("soft"),
            format!(
                "{soft}
"
            ),
        )
        .expect("soft");
        fs::write(
            folder.join("hard"),
            format!(
                "{hard}
"
            ),
        )
        .expect("hard");
    }

    #[test]
    fn bluetooth_is_blocked_when_every_bluetooth_radio_is() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        assert_eq!(bluetooth_blocked(dir.path()), None, "no radios at all");

        radio(dir.path(), "rfkill0", "wlan", "0", "0");
        assert_eq!(bluetooth_blocked(dir.path()), None, "wifi does not count");

        radio(dir.path(), "rfkill1", "bluetooth", "1", "0");
        assert_eq!(bluetooth_blocked(dir.path()), Some(true));

        radio(dir.path(), "rfkill2", "bluetooth", "0", "1");
        assert_eq!(
            bluetooth_blocked(dir.path()),
            Some(true),
            "a hard block counts"
        );

        radio(dir.path(), "rfkill3", "bluetooth", "0", "0");
        assert_eq!(bluetooth_blocked(dir.path()), Some(false));
    }

    #[test]
    fn oem_strings_match_whole_strings() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let entry = dir.path().join("sys/firmware/dmi/entries/11-0");
        fs::create_dir_all(&entry).expect("folder");
        // Type 11, length 5, handle, count 2, then the strings.
        let mut raw = vec![11, 5, 0, 0, 2];
        raw.extend_from_slice(b"ck-observe=10\0other\0\0");
        fs::write(entry.join("raw"), raw).expect("raw");
        assert!(!oem_string_present(dir.path(), "ck-observe=1"));
        assert!(oem_string_present(dir.path(), "ck-observe=10"));
        assert!(oem_string_present(dir.path(), "other"));
    }

    #[test]
    fn a_lock_that_does_not_drop_both_ways_is_not_enforcing() {
        let both = "chain output { type filter hook output priority filter; policy drop;
 socket cgroupv2 level 1 \"cknet.slice\" accept }
chain input { type filter hook input priority filter; policy drop; }";
        assert!(lock_drops_by_default(both));
        assert!(!lock_drops_by_default(
            &both.replace("policy drop;", "policy accept;")
        ));
        assert!(!lock_drops_by_default(&both.replace(
            "input priority filter; policy drop;",
            "input priority filter;"
        )));
        assert!(!lock_drops_by_default(
            &both.replace("cknet.slice", "other.slice")
        ));
        // Two drops that are both in the input chain do not make the output chain drop.
        let output_accepts = both
            .replace(
                "output priority filter; policy drop;",
                "output priority filter; policy accept;",
            )
            .replace(
                "input priority filter; policy drop;",
                "input priority filter; policy drop; policy drop;",
            );
        assert!(!lock_drops_by_default(&output_accepts));
        assert!(!lock_drops_by_default(""));
    }

    #[test]
    fn ssid_is_read_unescaped() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let file = dir.path().join(WIFI_CONNECTION);
        fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        fs::write(&file, "[wifi]\nssid=\\sa\\\\b\\s\n").expect("file");
        assert_eq!(wifi_ssid(dir.path()).as_deref(), Some(" a\\b "));
    }
}

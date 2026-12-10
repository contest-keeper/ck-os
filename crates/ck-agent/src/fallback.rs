//! Observe the conditions for the network fallback from within the uplink.

use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use ck_agent_uplink::{Error, Queue, Uplink};
use ck_protocol::Settings;
use ck_protocol::event::{FallbackReason, FallbackReport, FallbackState};
use ck_protocol::fallback::{MAX_FALLBACK_AFTER_S, MIN_FALLBACK_AFTER_S};
use ck_protocol::network::is_valid_domain;
use ck_protocol::wifi::Wifi;

use crate::connectivity::{Interface, parse_interfaces, terse_fields};
use crate::fallback_actions;
use crate::hub_commands::{capture_for, program_output};
use crate::self_test::{Runner, allowed_domains, judge_probe_args};

const USER_REQUESTED: u16 = 39;
const CARRIER_CHANGED: u16 = 40;
const SSID_NOT_FOUND: u16 = 53;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Normal,
    Suspect {
        since: Instant,
        venue: Venue,
    },
    Open {
        since: Instant,
    },
    Closing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Venue {
    Unverified,
    Addressed,
    Missing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hub {
    Unknown,
    Reachable,
    Unreachable,
}

impl Hub {
    /// Events the Hub or its ingress took in the same round count as a reply: they are not heard
    /// through the heartbeat, but the Hub is there.
    fn observe(error: Option<&Error>, events_delivered: bool) -> Self {
        if events_delivered {
            return Self::Reachable;
        }
        Self::from_heartbeat(error)
    }

    fn from_heartbeat(error: Option<&Error>) -> Self {
        match error {
            None | Some(Error::Rejected(_) | Error::IncompleteReply(_)) => Self::Reachable,
            Some(Error::Unreachable(_)) => Self::Unreachable,
            Some(_) => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy)]
struct Inputs {
    hub: Hub,
    judges_unreachable: bool,
    venue: Venue,
    contest_over: bool,
}

impl State {
    fn advance(self, now: Instant, delay: Option<Duration>, inputs: Inputs) -> Self {
        match self {
            Self::Open { .. }
                if inputs.contest_over || inputs.hub == Hub::Reachable || delay.is_none() =>
            {
                Self::Closing
            }
            Self::Open { .. } => self,
            Self::Closing => Self::Normal,
            _ => {
                // Unknown evidence cannot authorize relaxing the network policy.
                let Some(delay) = delay.filter(|_| {
                    !inputs.contest_over
                        && inputs.hub == Hub::Unreachable
                        && inputs.judges_unreachable
                        && inputs.venue != Venue::Unverified
                }) else {
                    return Self::Normal;
                };
                match self {
                    Self::Suspect { since, venue } if venue == inputs.venue => {
                        if now.saturating_duration_since(since) >= delay {
                            Self::Open { since: now }
                        } else {
                            self
                        }
                    }
                    // A change in the venue evidence starts a fresh interval, so a newly missing
                    // SSID cannot inherit the earlier time spent connected.
                    _ => Self::Suspect {
                        since: now,
                        venue: inputs.venue,
                    },
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Monitor {
    state: State,
    venue: VenueMonitor,
}

impl Monitor {
    pub(crate) fn after_heartbeat(
        &mut self,
        root: &Path,
        uplink: &Uplink,
        queue: &Queue,
        window: Option<ck_protocol::ContestWindow>,
        // The heartbeat error, whether events got through, and the stick clock minus the Hub's in ms.
        (error, events_delivered, clock_offset_ms): (Option<&Error>, bool, Option<i64>),
    ) -> bool {
        let settings: &Settings = uplink.settings();
        let delay = settings
            .fallback
            .as_ref()
            .filter(|policy| {
                policy.enabled
                    && (MIN_FALLBACK_AFTER_S..=MAX_FALLBACK_AFTER_S).contains(&policy.after_s)
            })
            .map(|policy| Duration::from_secs(u64::from(policy.after_s)));
        // A missing contest end gives the fallback no deadline to close by.
        let contest_over =
            || window.is_none_or(|window| past_end(window.end, crate::now(), clock_offset_ms));
        let hub = Hub::observe(error, events_delivered);
        let mut inputs = Inputs {
            hub,
            contest_over: contest_over(),
            judges_unreachable: false,
            venue: Venue::Unverified,
        };
        if delay.is_some()
            && !inputs.contest_over
            && matches!(self.state, State::Normal | State::Suspect { .. })
        {
            inputs.judges_unreachable = hub == Hub::Unreachable
                && all_judges_unreachable(&allowed_domains(root), judge_unreachable);
            // Read the venue after the probes so a user switch during a probe is still seen.
            inputs.venue = self.venue.sample(settings.wifi.as_ref(), &capture_for);
            inputs.contest_over = contest_over();
        }
        let deadline = window.map(|window| fallback_deadline(window.end, clock_offset_ms));
        let state = self.apply_transition(Instant::now(), delay, inputs, |reason| {
            report_transition(queue, uplink, reason, deadline)
        });
        matches!(state, State::Open { .. })
    }

    fn apply_transition(
        &mut self,
        now: Instant,
        delay: Option<Duration>,
        inputs: Inputs,
        apply: impl FnOnce(FallbackReason) -> bool,
    ) -> State {
        let before = self.state;
        self.advance_state(now, delay, inputs);
        match (before, self.state) {
            (State::Suspect { .. }, State::Open { .. }) => {
                if !apply(FallbackReason::HubAndJudgesUnreachable) {
                    self.state = State::Normal;
                }
            }
            (_, State::Closing) | (State::Closing, _) => {
                let reason = if inputs.contest_over {
                    FallbackReason::ContestOver
                } else {
                    FallbackReason::HubBack
                };
                self.state = if apply(reason) {
                    State::Normal
                } else {
                    State::Closing
                };
            }
            _ => {}
        }
        self.state
    }

    pub(crate) fn wait(
        &self,
        wait: Duration,
        window: Option<ck_protocol::ContestWindow>,
        clock_offset_ms: Option<i64>,
    ) -> Duration {
        match self.state {
            State::Normal => return wait,
            State::Suspect { .. } => return wait.min(Duration::from_secs(10)),
            // The close runs on a worker thread; polling its result needs no tighter loop.
            State::Closing => return wait.min(Duration::from_secs(5)),
            State::Open { .. } => {}
        }
        // An offline backoff must not keep the rule installed past the contest deadline.
        let remaining = window.map_or(Duration::ZERO, |window| {
            let now = crate::now().as_offset_date_time();
            Duration::try_from(fallback_deadline(window.end, clock_offset_ms) - now)
                .unwrap_or_default()
        });
        wait.min(remaining.max(Duration::from_secs(1)))
    }

    pub(crate) fn close_at_deadline(
        &mut self,
        queue: &Queue,
        uplink: &Uplink,
        window: Option<ck_protocol::ContestWindow>,
        offset: Option<i64>,
    ) -> bool {
        let open = matches!(self.state, State::Open { .. });
        if !open || window.is_some_and(|window| !past_end(window.end, crate::now(), offset)) {
            return open;
        }
        let inputs = Inputs {
            hub: Hub::Unknown,
            judges_unreachable: false,
            venue: Venue::Unverified,
            contest_over: true,
        };
        self.apply_transition(Instant::now(), None, inputs, |reason| {
            report_transition(queue, uplink, reason, None)
        });
        false
    }

    fn advance_state(&mut self, now: Instant, delay: Option<Duration>, inputs: Inputs) {
        let before = self.state;
        self.state = before.advance(now, delay, inputs);
        // No sampling happens while Open, so a Wi-Fi switch-off during it is not seen. After it closes,
        // a missing venue must first be seen addressed again before it can count.
        if matches!(self.state, State::Closing) && !matches!(before, State::Closing) {
            self.venue.user_disconnected = true;
        }
    }
}

/// A close that keeps failing is retried this often, not every loop.
const CLOSE_RETRY: Duration = Duration::from_secs(15);

type CloseHandle = std::thread::JoinHandle<Result<(), String>>;

#[derive(Default)]
struct CloseJob {
    running: Option<CloseHandle>,
    retry_at: Option<Instant>,
}

static CLOSE_JOB: std::sync::Mutex<CloseJob> = std::sync::Mutex::new(CloseJob {
    running: None,
    retry_at: None,
});

impl CloseJob {
    /// True once a close has finished; a failed one is retried after `CLOSE_RETRY`.
    fn poll(&mut self, now: Instant, spawn: impl FnOnce() -> Option<CloseHandle>) -> bool {
        if let Some(handle) = self.running.take() {
            if !handle.is_finished() {
                self.running = Some(handle);
                return false;
            }
            match handle.join() {
                Ok(Ok(())) => {
                    self.retry_at = None;
                    return true;
                }
                Ok(Err(error)) => tracing::warn!("fallback close will retry: {error}"),
                Err(_) => tracing::warn!("fallback close panicked; it will retry"),
            }
            self.retry_at = Some(now + CLOSE_RETRY);
            return false;
        }
        if self.retry_at.is_some_and(|at| now < at) {
            return false;
        }
        self.running = spawn();
        false
    }
}

/// The close can block for about two minutes, so it runs on a worker thread that the main loop
/// polls instead of freezing heartbeats and commands.
fn closed_off_loop() -> bool {
    let mut job = CLOSE_JOB
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    job.poll(Instant::now(), || {
        std::thread::Builder::new()
            .name("fallback-close".to_owned())
            .spawn(close_fallback)
            .inspect_err(|error| tracing::warn!("cannot start the fallback close: {error}"))
            .ok()
    })
}

fn close_fallback() -> Result<(), String> {
    capture_for(65, "systemctl", &["stop", "ck-fallback.service"])
        .map_err(|error| format!("stopping the fallback: {error}"))?;
    if fallback_actions::needs_cleanup() {
        capture_for(48, "systemctl", &["start", "ck-fallback-close.service"])
            .map_err(|error| format!("cleaning up the fallback: {error}"))?;
    }
    Ok(())
}

fn report_transition(
    queue: &Queue,
    uplink: &Uplink,
    reason: FallbackReason,
    deadline: Option<time::OffsetDateTime>,
) -> bool {
    let opening = reason == FallbackReason::HubAndJudgesUnreachable;
    let (ssid, bssid_sha256) = fallback_actions::access_point();
    if opening {
        let Some(deadline) = deadline else {
            return false;
        };
        let timestamp = deadline.unix_timestamp_nanos().to_string();
        if let Err(error) = ck_agent_config::write_atomic(
            &ck_agent_config::Root::new("/"),
            fallback_actions::DEADLINE,
            timestamp.as_bytes(),
            0o600,
        ) {
            tracing::warn!("cannot record the fallback deadline: {error}");
            return false;
        }
    }
    if opening {
        let result = capture_for(65, "systemctl", &["start", "ck-fallback.service"]);
        let _ = std::fs::remove_file(fallback_actions::DEADLINE);
        if let Err(error) = result {
            tracing::warn!("could not start fallback: {error}");
            return false;
        }
    } else if !closed_off_loop() {
        return false;
    }
    let at = crate::now();
    let mut report = FallbackReport {
        state: if opening {
            FallbackState::Opened
        } else {
            FallbackState::Closed
        },
        at,
        ssid,
        bssid_sha256,
        reason,
    };
    if !report.is_valid() {
        // The access point supplies the SSID, so omit it when it cannot be sent to the Hub.
        report.ssid = None;
    }
    let (stick, boot) = uplink.identity();
    let payload = serde_json::to_value(report).expect("a fallback report serializes");
    if let Err(error) = queue.push(stick, boot, ck_protocol::EventKind::Fallback, payload, at) {
        tracing::warn!("cannot queue the fallback report: {error}");
        if opening {
            // Temporary privileges must not be granted when the window cannot be recorded.
            let _ = capture_for(65, "systemctl", &["stop", "ck-fallback.service"]);
            return false;
        }
    }
    let notice = if opening {
        "The contest server cannot be reached. You may join another Wi-Fi network; everything you do is still recorded. Sign-in pages for captive portals are unavailable."
    } else {
        "Network fallback has closed. Keeper OS is returning to the venue network."
    };
    if let Err(error) = crate::hub_commands::tell_contestant(notice) {
        tracing::warn!("cannot show the fallback notice: {error}");
    }
    true
}

pub(crate) fn venue_allows_grant(wifi: bool) -> bool {
    let Some(devices) = device_snapshot(&capture_for) else {
        return false;
    };
    let kind = if wifi { "wifi" } else { "ethernet" };
    let mut relevant = devices
        .iter()
        .filter(|device| device.kind == kind)
        .peekable();
    // Unknown or user-driven changes after the outage sample cannot grant permissions.
    relevant.peek().is_some()
        && relevant.all(|device| {
            if wifi {
                matches!(device.reason, Some(0 | SSID_NOT_FOUND))
            } else {
                matches!(device.reason, Some(0 | CARRIER_CHANGED))
            }
        })
        && (!wifi
            || capture_for(
                4,
                "nmcli",
                &["-t", "-f", "WIFI-HW,WIFI", "general", "status"],
            )
            .is_ok_and(|radio| radio.trim() == "enabled:enabled"))
}

/// Over when either clock says so: a stick clock that runs behind must not keep the window open,
/// and the Hub's unsigned time can only close it earlier, never extend it.
fn past_end(
    end: ck_protocol::Timestamp,
    now: ck_protocol::Timestamp,
    clock_offset_ms: Option<i64>,
) -> bool {
    now.as_offset_date_time() >= fallback_deadline(end, clock_offset_ms)
}

fn fallback_deadline(
    end: ck_protocol::Timestamp,
    clock_offset_ms: Option<i64>,
) -> time::OffsetDateTime {
    end.as_offset_date_time()
        .saturating_add(time::Duration::milliseconds(
            clock_offset_ms.unwrap_or(0).min(0),
        ))
}

/// Judges are probed a few at a time: one slow answer each would hold the heartbeat loop for
/// the sum of their timeouts.
const PARALLEL_PROBES: usize = 8;

fn all_judges_unreachable(hosts: &[String], probe: impl Fn(&str) -> bool + Sync) -> bool {
    // An empty or malformed judge list cannot establish an outage.
    if hosts.is_empty() || !hosts.iter().all(|host| is_valid_domain(host)) {
        return false;
    }
    hosts.chunks(PARALLEL_PROBES).all(|chunk| {
        std::thread::scope(|scope| {
            let probes: Vec<_> = chunk
                .iter()
                .map(|host| scope.spawn(|| probe(host.strip_prefix('.').unwrap_or(host))))
                .collect();
            // A probe that panicked proves nothing.
            let answers: Vec<bool> = probes
                .into_iter()
                .map(|probe| probe.join().unwrap_or(false))
                .collect();
            answers.iter().all(|answer| *answer)
        })
    })
}

const PROBE_FORMAT: &str = "%{exitcode} %{http_connect} %{http_code}";

fn judge_unreachable(host: &str) -> bool {
    let Some(output) = probe(&format!("https://{host}/")) else {
        return false;
    };
    outage_confirmed(&output, || {
        // A denied plain request proves the local proxy is up without an SSL-bump handshake.
        probe("http://ck-proxy-check.invalid/").is_some_and(|answer| proxy_refused(&answer))
    })
}

fn probe(url: &str) -> Option<String> {
    // The uplink is already in cknet.slice, the same network slice as the self-test probe.
    let out = program_output(8, "curl", &judge_probe_args(url, PROBE_FORMAT)).ok()?;
    String::from_utf8(out.stdout).ok()
}

/// A failed probe through the proxy is an outage only when the proxy itself answered: its tunnel
/// failed (502 to 504), or curl gave up with no answer at all (28 and nothing) while the proxy is
/// alive, which is what a WAN that drops packets looks like. Tunnel denial, a dead local proxy and
/// the judge's own HTTP answers prove nothing.
fn outage_confirmed(output: &str, proxy_alive: impl FnOnce() -> bool) -> bool {
    let fields: Vec<&str> = output.split_ascii_whitespace().collect();
    match fields.as_slice() {
        ["56", "502" | "503" | "504", "000"] | ["28", "200", "000"] => true,
        ["28", "000", "000"] => proxy_alive(),
        _ => false,
    }
}

fn proxy_refused(output: &str) -> bool {
    output.split_ascii_whitespace().eq(["0", "000", "403"])
}

#[derive(Default)]
struct VenueMonitor {
    user_disconnected: bool,
    wired_device: Option<String>,
}

impl VenueMonitor {
    fn sample(&mut self, wifi: Option<&Wifi>, run: Runner) -> Venue {
        self.read(wifi, run).unwrap_or(Venue::Unverified)
    }

    fn read(&mut self, wifi: Option<&Wifi>, run: Runner) -> Option<Venue> {
        let kind = if wifi.is_some() { "wifi" } else { "ethernet" };
        let devices = device_snapshot(run)?;
        let relevant: Vec<&Interface> = devices
            .iter()
            .filter(|device| device.kind == kind)
            .collect();
        let mut venue = match wifi {
            Some(wifi) => wifi_venue(wifi, &relevant, run),
            None => self.wired_venue(&relevant),
        };
        let user_requested = |devices: &[Interface]| {
            devices
                .iter()
                .any(|device| device.kind == kind && device.reason == Some(USER_REQUESTED))
        };
        let mut user_disconnect = user_requested(&devices);
        if wifi.is_some() {
            // The rescan above can take seconds: a disconnect made during it is seen in a fresh read.
            user_disconnect |= user_requested(&device_snapshot(run)?);
            let radio = run(
                4,
                "nmcli",
                &["-t", "-f", "WIFI-HW,WIFI", "general", "status"],
            )
            .ok()?;
            user_disconnect |= radio.trim().ends_with(":disabled");
            // A hardware kill or an unknown radio state proves nothing. Only a Wi-Fi venue depends on
            // the radio: a wired venue works with it off, or with no Wi-Fi hardware at all.
            if !user_disconnect && radio.trim() != "enabled:enabled" {
                return None;
            }
        }
        // Remember deliberate disconnects even if NetworkManager later replaces the reason code.
        if user_disconnect {
            self.user_disconnected = true;
            return None;
        }
        if venue == Venue::Addressed {
            self.user_disconnected = false;
        }
        if self.user_disconnected {
            venue = Venue::Unverified;
        }
        Some(venue)
    }

    fn wired_venue(&mut self, devices: &[&Interface]) -> Venue {
        if let Some(device) = devices.iter().find(|device| addressed(device)) {
            self.wired_device = Some(device.name.clone());
            return Venue::Addressed;
        }
        // An empty Ethernet socket is not evidence that the venue's cable disappeared.
        if devices.iter().any(|device| {
            Some(&device.name) == self.wired_device.as_ref()
                && state_is(device, "20")
                && device.carrier == "off"
                && device.reason == Some(CARRIER_CHANGED)
        }) {
            return Venue::Missing;
        }
        Venue::Unverified
    }
}

fn device_snapshot(run: Runner) -> Option<Vec<Interface>> {
    let devices = run(4, "nmcli", &[
        "-t", "-f",
        "GENERAL.DEVICE,GENERAL.DBUS-PATH,GENERAL.TYPE,GENERAL.STATE,GENERAL.REASON,GENERAL.CONNECTION,IP4.ADDRESS,IP6.ADDRESS,WIRED-PROPERTIES.CARRIER",
        "device", "show",
    ]).ok()?;
    Some(parse_interfaces(&devices))
}

fn wifi_venue(wifi: &Wifi, devices: &[&Interface], run: Runner) -> Venue {
    if devices
        .iter()
        .any(|device| device.connection == "ck-wifi" && addressed(device))
    {
        return Venue::Addressed;
    }
    // A hidden SSID or an unfinished scan cannot prove the venue disappeared.
    if wifi.hidden
        || devices.is_empty()
        || !devices.iter().all(|device| {
            state_is(device, "30") && matches!(device.reason, Some(0 | SSID_NOT_FOUND))
        })
    {
        return Venue::Unverified;
    }
    let before: Option<Vec<_>> = devices
        .iter()
        .map(|device| last_scan(device, run))
        .collect();
    let Some(before) = before else {
        return Venue::Unverified;
    };
    match run(
        10,
        "nmcli",
        &[
            "--wait", "8", "-t", "-f", "SSID", "device", "wifi", "list", "--rescan", "yes",
        ],
    ) {
        Ok(scan)
            // nmcli may print cached results when a rescan fails. Require LastScan to advance.
            if devices.iter().zip(before).all(|(device, before)| {
                last_scan(device, run).is_some_and(|after| after > before)
            }) && scan.lines().all(
                |line| matches!(terse_fields(line).as_slice(), [name] if name != &wifi.ssid),
            ) =>
        {
            Venue::Missing
        }
        Ok(_) | Err(_) => Venue::Unverified,
    }
}

fn last_scan(device: &Interface, run: Runner) -> Option<i64> {
    if device.bus_path.is_empty() {
        return None;
    }
    let value = run(
        2,
        "busctl",
        &[
            "--system",
            "get-property",
            "org.freedesktop.NetworkManager",
            &device.bus_path,
            "org.freedesktop.NetworkManager.Device.Wireless",
            "LastScan",
        ],
    )
    .ok()?;
    value.trim().strip_prefix("x ")?.parse().ok()
}

fn addressed(device: &Interface) -> bool {
    state_is(device, "100")
        && device.reason == Some(0)
        && device.addresses.iter().any(|address| {
            let Some((address, _)) = address.split_once('/') else {
                return false;
            };
            match address.parse::<IpAddr>() {
                Ok(IpAddr::V4(address)) => {
                    !address.is_unspecified() && !address.is_loopback() && !address.is_link_local()
                }
                Ok(IpAddr::V6(address)) => {
                    !address.is_unspecified()
                        && !address.is_loopback()
                        && !address.is_unicast_link_local()
                }
                Err(_) => false,
            }
        })
}

fn state_is(device: &Interface, state: &str) -> bool {
    device.state.split_ascii_whitespace().next() == Some(state)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const DELAY: Duration = Duration::from_secs(120);
    const OUTAGE: Inputs = Inputs {
        hub: Hub::Unreachable,
        judges_unreachable: true,
        venue: Venue::Addressed,
        contest_over: false,
    };

    #[test]
    fn a_failed_open_cannot_publish_an_open_window() {
        let start = Instant::now();
        let mut monitor = Monitor::default();
        monitor.advance_state(start, Some(DELAY), OUTAGE);
        assert_eq!(
            monitor.apply_transition(start + DELAY, Some(DELAY), OUTAGE, |_| false),
            State::Normal
        );
    }

    #[test]
    fn a_failed_close_is_not_retried_before_the_backoff_and_runs_off_the_loop() {
        let mut job = CloseJob::default();
        let start = Instant::now();
        let failing = || Some(std::thread::spawn(|| Err("stuck".to_owned())));
        assert!(!job.poll(start, failing));
        while job.running.as_ref().is_some_and(|h| !h.is_finished()) {
            std::thread::yield_now();
        }
        assert!(!job.poll(start, || panic!("no second spawn while finished")));
        assert!(!job.poll(start + CLOSE_RETRY / 2, || panic!("backoff not over")));
        let mut spawned = false;
        assert!(!job.poll(start + CLOSE_RETRY, || {
            spawned = true;
            Some(std::thread::spawn(|| Ok(())))
        }));
        assert!(spawned);
        while job.running.as_ref().is_some_and(|h| !h.is_finished()) {
            std::thread::yield_now();
        }
        assert!(job.poll(start + CLOSE_RETRY, || panic!("done")));
        assert!(job.retry_at.is_none());
    }

    #[test]
    fn a_user_disconnect_never_calls_the_privileged_open_action() {
        let start = Instant::now();
        let mut monitor = Monitor::default();
        monitor.advance_state(start, Some(DELAY), OUTAGE);
        let off = Inputs {
            venue: Venue::Unverified,
            ..OUTAGE
        };
        assert_eq!(
            monitor.apply_transition(start + DELAY, Some(DELAY), off, |_| panic!(
                "must stay closed"
            )),
            State::Normal
        );
    }

    #[test]
    fn an_addressed_venue_opens_only_at_the_configured_delay() {
        let start = Instant::now();
        let suspect = State::Normal.advance(start, Some(DELAY), OUTAGE);
        assert_eq!(
            suspect,
            State::Suspect {
                since: start,
                venue: Venue::Addressed
            }
        );
        assert_eq!(
            suspect.advance(start + Duration::from_secs(119), Some(DELAY), OUTAGE),
            suspect
        );
        assert_eq!(
            suspect.advance(start + DELAY, Some(DELAY), OUTAGE),
            State::Open {
                since: start + DELAY
            }
        );
    }

    #[test]
    fn uncertain_or_reachable_inputs_cancel_the_outage() {
        let start = Instant::now();
        let suspect = State::Normal.advance(start, Some(DELAY), OUTAGE);
        for inputs in [
            Inputs {
                hub: Hub::Reachable,
                ..OUTAGE
            },
            Inputs {
                hub: Hub::Unknown,
                ..OUTAGE
            },
            Inputs {
                judges_unreachable: false,
                ..OUTAGE
            },
            Inputs {
                venue: Venue::Unverified,
                ..OUTAGE
            },
            Inputs {
                contest_over: true,
                ..OUTAGE
            },
        ] {
            assert_eq!(
                suspect.advance(start + DELAY, Some(DELAY), inputs),
                State::Normal
            );
        }
        assert_eq!(suspect.advance(start + DELAY, None, OUTAGE), State::Normal);
    }

    #[test]
    fn a_missing_venue_needs_the_entire_delay_since_it_was_last_seen() {
        let start = Instant::now();
        let suspect = State::Normal.advance(start, Some(DELAY), OUTAGE);
        let gone = Inputs {
            venue: Venue::Missing,
            ..OUTAGE
        };
        let missing = suspect.advance(start + DELAY, Some(DELAY), gone);
        assert_eq!(
            missing,
            State::Suspect {
                since: start + DELAY,
                venue: Venue::Missing
            }
        );
        assert_eq!(
            missing.advance(start + DELAY * 2, Some(DELAY), gone),
            State::Open {
                since: start + DELAY * 2
            }
        );
    }

    #[test]
    fn a_hub_reply_or_contest_end_closes_the_window() {
        let start = Instant::now();
        let open = State::Open { since: start };
        for inputs in [
            Inputs {
                hub: Hub::Reachable,
                ..OUTAGE
            },
            Inputs {
                contest_over: true,
                ..OUTAGE
            },
        ] {
            let closing = open.advance(start, Some(DELAY), inputs);
            assert_eq!(closing, State::Closing);
            assert_eq!(closing.advance(start, Some(DELAY), inputs), State::Normal);
        }
        assert_eq!(open.advance(start, Some(DELAY), OUTAGE), open);
    }

    fn wifi() -> Wifi {
        Wifi {
            ssid: "venue:main".to_owned(),
            password: None,
            security: None,
            hidden: false,
        }
    }

    fn network<'a>(
        switch: &'a str,
        devices: &'a str,
        scan: Result<(&'a str, i64), &'a str>,
    ) -> impl Fn(u64, &str, &[&str]) -> Result<String, String> + 'a {
        let last_scan = Cell::new(1);
        move |_, program, args| {
            if program == "busctl" {
                assert_eq!(args.last().copied(), Some("LastScan"));
                return Ok(format!("x {}", last_scan.get()));
            }
            assert_eq!(program, "nmcli");
            match args.last().copied() {
                Some("status") => Ok(switch.to_owned()),
                Some("show") => Ok(devices.to_owned()),
                Some("yes") => scan
                    .map(|(ssid, stamp)| {
                        last_scan.set(stamp);
                        ssid.to_owned()
                    })
                    .map_err(str::to_owned),
                _ => panic!("unexpected nmcli arguments"),
            }
        }
    }

    const WIFI_IDLE: &str = "GENERAL.DEVICE:wlan0\nGENERAL.DBUS-PATH:/org/freedesktop/NetworkManager/Devices/2\nGENERAL.TYPE:wifi\nGENERAL.STATE:30 (disconnected)\nGENERAL.REASON:0 (No reason given)";
    const WIFI_CONNECTED: &str = "GENERAL.DEVICE:wlan0\nGENERAL.TYPE:wifi\nGENERAL.STATE:100 (connected)\nGENERAL.REASON:0 (No reason given)\nGENERAL.CONNECTION:ck-wifi\nIP4.ADDRESS[1]:192.0.2.3/24";

    #[test]
    fn switching_off_wifi_or_disconnecting_it_never_opens() {
        let wifi = wifi();
        let user_disconnect = WIFI_IDLE.replace("0 (No reason given)", "39 (User requested)");
        for (radio, device) in [
            ("enabled:disabled", WIFI_IDLE),
            ("enabled:enabled", &user_disconnect),
        ] {
            let mut network_monitor = VenueMonitor::default();
            let start = Instant::now();
            let suspect = State::Normal.advance(start, Some(DELAY), OUTAGE);
            let run = network(radio, device, Ok(("", 2)));
            let venue = network_monitor.sample(Some(&wifi), &run);
            let normal = suspect.advance(start + DELAY, Some(DELAY), Inputs { venue, ..OUTAGE });
            assert_eq!(normal, State::Normal);

            let run = network("enabled:enabled", WIFI_IDLE, Ok(("", 2)));
            assert_eq!(network_monitor.sample(Some(&wifi), &run), Venue::Unverified);
            let run = network("enabled:enabled", WIFI_CONNECTED, Ok(("", 2)));
            assert_eq!(network_monitor.sample(Some(&wifi), &run), Venue::Addressed);
            let run = network("enabled:enabled", WIFI_IDLE, Ok(("", 2)));
            assert_eq!(network_monitor.sample(Some(&wifi), &run), Venue::Missing);
        }
    }

    #[test]
    fn only_a_fresh_scan_proves_a_visible_venue_has_disappeared() {
        let mut monitor = VenueMonitor::default();
        let mut wifi = wifi();
        for (scan, expected) in [
            (Ok((r"venue\:main", 2)), Venue::Unverified),
            (Err("scan failed"), Venue::Unverified),
            (Ok(("replacement", 1)), Venue::Unverified),
            (Ok(("replacement", 2)), Venue::Missing),
        ] {
            let run = network("enabled:enabled", WIFI_IDLE, scan);
            assert_eq!(monitor.sample(Some(&wifi), &run), expected);
        }
        wifi.hidden = true;
        let run = network("enabled:enabled", WIFI_IDLE, Ok(("", 2)));
        assert_eq!(monitor.sample(Some(&wifi), &run), Venue::Unverified);
    }

    #[test]
    fn only_a_previously_addressed_wired_venue_can_go_missing() {
        let mut monitor = VenueMonitor::default();
        let connected = "GENERAL.DEVICE:eth0\nGENERAL.TYPE:ethernet\nGENERAL.STATE:100 (connected)\nGENERAL.REASON:0 (No reason given)\nWIRED-PROPERTIES.CARRIER:on\nIP4.ADDRESS[1]:192.0.2.3/24";
        let lost = "GENERAL.DEVICE:eth0\nGENERAL.TYPE:ethernet\nGENERAL.STATE:20 (unavailable)\nGENERAL.REASON:40 (Carrier/link changed)\nWIRED-PROPERTIES.CARRIER:off";
        let run = network("enabled:enabled", lost, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Unverified);
        let run = network("enabled:enabled", connected, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Addressed);
        let run = network("enabled:enabled", lost, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Missing);
        // The Wi-Fi radio has no say on a cabled venue.
        let run = network("enabled:disabled", lost, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Missing);
    }

    const ETH_CONNECTED: &str = "GENERAL.DEVICE:eth0\nGENERAL.TYPE:ethernet\nGENERAL.STATE:100 (connected)\nGENERAL.REASON:0 (No reason given)\nWIRED-PROPERTIES.CARRIER:on\nIP4.ADDRESS[1]:192.0.2.3/24";

    #[test]
    fn a_cabled_venue_counts_with_wifi_switched_off_or_missing() {
        for radio in [
            "enabled:disabled",
            "missing:disabled",
            "disabled:enabled",
            "missing:enabled",
        ] {
            let mut monitor = VenueMonitor::default();
            let run = network(radio, ETH_CONNECTED, Ok(("", 2)));
            assert_eq!(monitor.sample(None, &run), Venue::Addressed, "{radio}");
        }
    }

    #[test]
    fn a_user_disconnect_on_a_cabled_venue_holds_until_it_is_addressed_again() {
        let mut monitor = VenueMonitor::default();
        let lost = "GENERAL.DEVICE:eth0\nGENERAL.TYPE:ethernet\nGENERAL.STATE:20 (unavailable)\nGENERAL.REASON:40 (Carrier/link changed)\nWIRED-PROPERTIES.CARRIER:off";
        let user = ETH_CONNECTED
            .replace("100 (connected)", "30 (disconnected)")
            .replace("0 (No reason given)", "39 (User requested)");
        let run = network("enabled:enabled", ETH_CONNECTED, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Addressed);
        let run = network("enabled:enabled", &user, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Unverified);
        let run = network("enabled:enabled", lost, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Unverified);
        let run = network("enabled:enabled", ETH_CONNECTED, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Addressed);
        let run = network("enabled:enabled", lost, Ok(("", 2)));
        assert_eq!(monitor.sample(None, &run), Venue::Missing);
    }

    #[test]
    fn a_wifi_hardware_kill_never_opens() {
        let mut monitor = VenueMonitor::default();
        let run = network("disabled:enabled", WIFI_IDLE, Ok(("", 2)));
        assert_eq!(monitor.sample(Some(&wifi()), &run), Venue::Unverified);
    }

    #[test]
    fn a_disconnect_during_the_rescan_is_seen_and_never_opens() {
        let mut monitor = VenueMonitor::default();
        let user = WIFI_IDLE.replace("0 (No reason given)", "39 (User requested)");
        let reads = Cell::new(0);
        let inner = network("enabled:enabled", WIFI_IDLE, Ok(("", 2)));
        let run = |timeout: u64, program: &str, args: &[&str]| {
            if args.last().copied() == Some("show") {
                reads.set(reads.get() + 1);
                // The first read is before the rescan, the second after it.
                return Ok(if reads.get() == 1 {
                    WIFI_IDLE.to_owned()
                } else {
                    user.clone()
                });
            }
            inner(timeout, program, args)
        };
        assert_eq!(monitor.sample(Some(&wifi()), &run), Venue::Unverified);
        assert!(monitor.user_disconnected);
    }

    #[test]
    fn after_an_open_window_closes_a_missing_venue_must_be_seen_addressed_first() {
        let mut monitor = Monitor::default();
        let start = Instant::now();
        monitor.state = State::Open { since: start };
        monitor.advance_state(
            start,
            Some(DELAY),
            Inputs {
                hub: Hub::Reachable,
                ..OUTAGE
            },
        );
        assert_eq!(monitor.state, State::Closing);
        let run = network("enabled:enabled", WIFI_IDLE, Ok(("", 2)));
        assert_eq!(monitor.venue.sample(Some(&wifi()), &run), Venue::Unverified);
        let run = network("enabled:enabled", WIFI_CONNECTED, Ok(("", 2)));
        assert_eq!(monitor.venue.sample(Some(&wifi()), &run), Venue::Addressed);
    }

    #[test]
    fn many_judges_are_all_probed_a_few_at_a_time() {
        let hosts: Vec<String> = (0..20).map(|n| format!("judge{n}.example")).collect();
        let probed = std::sync::atomic::AtomicUsize::new(0);
        assert!(all_judges_unreachable(&hosts, |_| {
            probed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }));
        assert_eq!(probed.into_inner(), 20);
        assert!(!all_judges_unreachable(&hosts, |host| host != "judge13.example"));
    }

    #[test]
    fn events_that_get_through_count_as_a_reachable_hub() {
        let down = Error::Unreachable("no route".to_owned());
        assert!(Hub::observe(Some(&down), false) == Hub::Unreachable);
        assert!(Hub::observe(Some(&down), true) == Hub::Reachable);
        assert!(Hub::observe(None, false) == Hub::Reachable);
    }

    #[test]
    fn the_contest_is_over_when_either_clock_says_so() {
        let end: ck_protocol::Timestamp = "2026-12-09T12:00:00Z".parse().expect("end");
        let at = |text: &str| -> ck_protocol::Timestamp { text.parse().expect("time") };
        // The stick clock is 5 minutes behind the Hub: local 11:57, Hub 12:02.
        assert!(!past_end(end, at("2026-12-09T11:57:00Z"), None));
        assert!(past_end(end, at("2026-12-09T11:57:00Z"), Some(-300_000)));
        assert!(past_end(end, at("2026-12-09T12:00:00Z"), None));
        // A Hub clock that runs behind cannot keep it open once the stick clock says it is over.
        assert!(past_end(end, at("2026-12-09T12:01:00Z"), Some(600_000)));
    }

    #[test]
    fn every_configured_judge_must_be_confirmed_unreachable() {
        let hosts = vec![".a.example".to_owned(), "b.example".to_owned()];
        assert!(all_judges_unreachable(&hosts, |host| matches!(
            host,
            "a.example" | "b.example"
        )));
        assert!(!all_judges_unreachable(&hosts, |host| host == "a.example"));
        assert!(!all_judges_unreachable(&[], |_| true));
        assert!(!all_judges_unreachable(
            &["https://a.example".to_owned()],
            |_| true
        ));

        assert!(outage_confirmed("56 503 000", || false));
        assert!(outage_confirmed("28 200 000", || false));
        assert!(!outage_confirmed("0 200 403", || true));
        assert!(!outage_confirmed("0 200 503", || true));
        assert!(!outage_confirmed("7 000 000", || true));
        assert!(!outage_confirmed("", || true));
    }

    #[test]
    fn a_curl_timeout_is_an_outage_only_while_the_proxy_answers() {
        // The WAN drops packets: curl waits 5 s for a tunnel the proxy is still trying to open.
        assert!(outage_confirmed("28 000 000", || true));
        assert!(
            !outage_confirmed("28 000 000", || false),
            "a dead or hung proxy is not the outage"
        );
        assert!(proxy_refused("0 000 403"));
        assert!(!proxy_refused("0 200 403"));
        assert!(!proxy_refused("28 000 000"));
        assert!(!proxy_refused("0 200 404"));
    }

    #[test]
    fn an_http_answer_or_a_tunnel_denial_is_never_an_outage() {
        for answer in [
            "0 200 404",
            "0 200 200",
            "0 200 000",
            "56 403 000",
            "56 000 000",
        ] {
            assert!(!outage_confirmed(answer, || true), "{answer}");
        }
    }
}

//! A picture of the screen at the moment the firewall blocks something.
//!
//! `tail -F` hands over each line of Squid's log as it is written, so nothing waits for a timer and a rotated
//! log is followed. The picture is the one of the screen when the browser asked (see `frames`), not one taken
//! after the line arrived. A refused request is an event; the alert goes out at once, but not for every refusal: a
//! browser asks for many things nobody typed. A stick of a `VJudge` contest also alerts on a `VJudge`
//! page outside that contest.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ck_agent_uplink::{AlertKind, Queue, Uplink};
use ck_protocol::Platform;

use crate::frames::Frames;
use crate::hub_commands::SystemExecutor;

/// The least time between two alerts, so a page full of blocked trackers is one alert.
const PAUSE: Duration = Duration::from_secs(30);
/// Alerts in one `WINDOW`, so a stuck loop of refusals cannot fill the Hub with pictures.
const MOST: usize = 20;
/// The count and the memory of hosts run out after this long. A limit per boot would let a contestant use up the
/// twenty alerts with junk hosts early and then go to a forbidden site unreported for the rest of a long contest.
const WINDOW: Duration = Duration::from_secs(3600);

/// The host of a line of Squid's log when the proxy refused the request.
pub fn blocked_host(line: &str) -> Option<String> {
    let entry = ck_capture::parse_network_line(line)?;
    let refused = entry["result"].as_str()?.starts_with("TCP_DENIED");
    refused.then(|| entry["host"].as_str().unwrap_or_default().to_owned())
}

/// When the browser asked, from a line of Squid's log: the line is written when the request ends
/// (`seconds.millis`), and the next field is how long it took in milliseconds.
fn requested_at(line: &str) -> Option<ck_protocol::Timestamp> {
    let mut fields = line.split_whitespace();
    let (seconds, millis) = fields.next()?.split_once('.')?;
    let ended = seconds
        .parse::<u64>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(millis.get(..3)?.parse::<u64>().ok()?)?;
    let ended = i64::try_from(ended).ok()?;
    let took = i64::try_from(fields.next()?.parse::<u64>().ok()?).ok()?;
    let at = time::OffsetDateTime::from_unix_timestamp_nanos(
        i128::from(ended.checked_sub(took)?) * 1_000_000,
    )
    .ok()?;
    Some(ck_protocol::Timestamp::from(at))
}

/// A `VJudge` page outside the contest, read with the runs submitted up to now: which page it is, for
/// the limiter, and what to tell the Hub. Pages can read the same once possible tokens are starred
/// out, so they are told apart by the address without its query, which stays on the stick.
fn outside_page(line: &str, contest_id: &str, runs: &Path) -> Option<(String, String)> {
    // Most lines are other sites: the file is not read for them.
    if !line.to_ascii_lowercase().contains("vjudge.net") {
        return None;
    }
    let own = match std::fs::read_to_string(runs) {
        Ok(own) => Some(own),
        // No file yet means nothing was submitted.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(error) => {
            tracing::warn!("the stick's own runs cannot be read, so no run is flagged: {error}");
            None
        }
    };
    let what = ck_capture::vjudge_outside(line, contest_id, own.as_deref())?;
    let page = line.split_whitespace().nth(6)?.split(['?', '#']).next()?;
    Some((page.to_owned(), what))
}

/// Says which refusals or pages become alerts: each once per `WINDOW`, and not too many, not too close together.
pub struct Limiter {
    seen: HashMap<String, Instant>,
    sent: VecDeque<Instant>,
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            seen: HashMap::new(),
            sent: VecDeque::new(),
        }
    }

    pub fn allow(&mut self, host: &str, now: Instant) -> bool {
        let expired = |at: Instant| now.saturating_duration_since(at) >= WINDOW;
        self.seen.retain(|_, at| !expired(*at));
        while self.sent.front().is_some_and(|at| expired(*at)) {
            self.sent.pop_front();
        }
        if self.seen.contains_key(host) || self.sent.len() >= MOST {
            return false;
        }
        if self
            .sent
            .back()
            .is_some_and(|last| now.saturating_duration_since(*last) < PAUSE)
        {
            return false;
        }
        self.seen.insert(host.to_owned(), now);
        self.sent.push_back(now);
        true
    }
}

/// Follows the proxy's log from a thread of its own. A stick with no Hub address has no use for it.
pub fn watch(root: &Path, log: &Path, runs: &Path) {
    let root = root.to_owned();
    let log = log.to_owned();
    let runs = runs.to_owned();
    let spawned = std::thread::Builder::new().spawn(move || {
        let (Ok(uplink), Ok(queue)) = (Uplink::load(&root), Queue::open_system(&root)) else {
            tracing::warn!(
                "blocked sites will not be reported: the settings or the queue cannot be read"
            );
            return;
        };
        let frames = Frames::start();
        run(&uplink, &queue, &log, &runs, &frames);
    });
    if let Err(error) = spawned {
        tracing::warn!("blocked sites will not be reported: {error}");
    }
}

fn run(uplink: &Uplink, queue: &Queue, log: &PathBuf, runs: &Path, frames: &Frames) {
    let executor = SystemExecutor {
        frames: Some(frames),
        ..SystemExecutor::default()
    };
    let contest = uplink.contest();
    let vjudge = (contest.platform == Platform::Vjudge).then(|| contest.contest_id.trim());
    let mut blocked = Limiter::new();
    // A limit of its own: the trackers every page asks for are refused, and must not use up or
    // hold back the alerts about the contest.
    let mut outside = Limiter::new();
    loop {
        // -n 0: only what is written from now on. The log of an earlier boot is not an alert.
        let child = Command::new("tail")
            .args(["-F", "-n", "0"])
            .arg(log)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(mut child) => {
                if let Some(out) = child.stdout.take() {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        let (kind, page, what, limiter) = if let Some(host) = blocked_host(&line) {
                            (AlertKind::Blocked, host.clone(), host, &mut blocked)
                        } else if let Some((page, what)) =
                            vjudge.and_then(|id| outside_page(&line, id, runs))
                        {
                            (AlertKind::Outside, page, what, &mut outside)
                        } else {
                            continue;
                        };
                        if !limiter.allow(&page, Instant::now()) {
                            continue;
                        }
                        let at = requested_at(&line).unwrap_or_else(|| {
                            ck_protocol::Timestamp::from(time::OffsetDateTime::now_utc())
                        });
                        if let Err(error) = uplink.network_alert(queue, &executor, kind, &what, at)
                        {
                            tracing::warn!("an alert could not be reported: {error}");
                        }
                    }
                }
                let _ = child.wait();
            }
            Err(error) => tracing::warn!("cannot follow the proxy log: {error}"),
        }
        // tail ended (it was killed): start it again, not in a tight loop.
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DENIED: &str = "1763312345.123 4 127.0.0.1 TCP_DENIED/403 3920 CONNECT chat.example.org:443 - HIER_NONE/- text/html";

    #[test]
    fn only_a_refused_request_names_a_host() {
        assert_eq!(
            blocked_host(DENIED).as_deref(),
            Some("chat.example.org:443")
        );
        let carried = DENIED.replace("TCP_DENIED/403", "TCP_TUNNEL/200");
        assert_eq!(blocked_host(&carried), None);
        assert_eq!(blocked_host("not a log line"), None);
    }

    #[test]
    fn the_alert_time_is_when_the_browser_asked() {
        let at = requested_at(DENIED).expect("time").as_offset_date_time();
        // Ended at .123, took 4 ms.
        assert_eq!(at.unix_timestamp_nanos(), 1_763_312_345_119_000_000);
        for line in [
            "",
            "x 4 c",
            "1763312345 4 c",
            "1763312345.1 4 c",
            "1763312345.123 -4 c",
            "99999999999999999999.123 4 c",
            "18446744073709551.615 4 c",
        ] {
            assert_eq!(requested_at(line), None, "{line}");
        }
    }

    #[test]
    fn runs_that_cannot_be_read_flag_no_run_but_other_pages() {
        let dir = tempfile::tempdir().expect("temp dir");
        let runs = dir.path().join("runs");
        // Not text, so reading it fails whoever runs the test.
        std::fs::write(&runs, [0xff]).expect("write");
        let line = |path: &str| {
            format!("1.0 1 c TCP_MISS/200 1 GET https://vjudge.net{path} - HIER_DIRECT/1 text/html")
        };
        assert_eq!(outside_page(&line("/solution/111"), "1", &runs), None);
        assert!(outside_page(&line("/status"), "1", &runs).is_some());
        // Two pages that read the same to the Hub are still two pages to the limiter.
        let first = outside_page(&line("/user/AbCdEfGh?x=1"), "1", &runs).expect("outside");
        let second = outside_page(&line("/user/HgFeDcBa"), "1", &runs).expect("outside");
        assert_eq!(first.1, second.1);
        assert_ne!(first.0, second.0);
        assert!(!first.0.contains('?'));
    }

    #[test]
    fn a_host_is_reported_once_and_alerts_keep_apart() {
        let mut limiter = Limiter::new();
        let start = Instant::now();
        assert!(limiter.allow("a.example", start));
        assert!(!limiter.allow("b.example", start + Duration::from_secs(5)));
        assert!(limiter.allow("b.example", start + PAUSE));
        assert!(!limiter.allow("a.example", start + PAUSE * 3));
        for n in 0..MOST {
            let _ = limiter.allow(
                &format!("h{n}.example"),
                start + PAUSE * (4 + u32::try_from(n).expect("small")),
            );
        }
        assert!(!limiter.allow("new.example", start + PAUSE * 100));
    }

    #[test]
    fn the_limits_start_again_after_the_window() {
        let mut limiter = Limiter::new();
        let start = Instant::now();
        for n in 0..MOST {
            let step = PAUSE * u32::try_from(n).expect("small");
            assert!(limiter.allow(&format!("junk{n}.example"), start + step));
        }
        // A contestant used up the alerts with junk hosts: a forbidden site is silent now, but only for the window.
        let later = start + PAUSE * 25;
        assert!(!limiter.allow("forbidden.example", later));
        assert!(limiter.allow("forbidden.example", start + WINDOW + PAUSE * 25));
        // The same host is reported again in a later window.
        assert!(limiter.allow("junk0.example", start + WINDOW * 2));
    }

    #[test]
    fn alerts_leave_the_window_one_by_one() {
        let mut limiter = Limiter::new();
        let start = Instant::now();
        let minute = Duration::from_secs(60);
        for n in 0..MOST {
            assert!(limiter.allow(
                &format!("h{n}.example"),
                start + minute * u32::try_from(n).expect("small")
            ));
        }
        // 20 alerts are in the last hour. One second before the first one is an hour old, nothing new is let through.
        assert!(!limiter.allow(
            "new.example",
            start + WINDOW.saturating_sub(Duration::from_secs(1))
        ));
        // At the hour the first one leaves and its host may be reported again.
        assert!(limiter.allow("h0.example", start + WINDOW));
        // The pause is over, but 20 alerts are still in the window, so another new host waits.
        assert!(!limiter.allow("other.example", start + WINDOW + PAUSE));
    }
}

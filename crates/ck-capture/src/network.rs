//! The network history: what the proxy carried or refused, read from Squid's access log.
//!
//! Each line becomes one entry with the time, the method, the site, the path without its query and
//! with anything that could be a token starred out, the answer, the size and the type. Queries,
//! cookies and bodies are never in an entry, so a password or a session id cannot travel with it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::{EventKind, EventSink};

/// Entries in one event. The queue refuses a payload over 16 KB; with the length limits below this
/// stays well under it.
const ENTRIES_PER_EVENT: usize = 30;
/// How much of the log one round reads, so a burst of traffic goes out over a few rounds and stays
/// under the Hub's limit on messages per minute.
const READ_PER_ROUND: u64 = 64 * 1024;
/// Serialized size of the entries of one event, under the queue's 16 KB payload limit.
const MAX_EVENT_BYTES: usize = 12 * 1024;
const MAX_HOST: usize = 80;
const MAX_PATH: usize = 100;
const MAX_TYPE: usize = 40;

/// One line of Squid's `squid` log format, or `None` for a line that is not one:
/// `time elapsed client result/status bytes method url user hierarchy/peer type`, then the
/// optional `Sec-Fetch-Mode`, `-User` and `-Dest` request headers (`-` when absent; see ck-capture.conf).
pub fn parse_line(line: &str) -> Option<Value> {
    let mut parts = line.split_whitespace();
    let time = parts.next()?.split('.').next()?.parse::<i64>().ok()?;
    let elapsed = parts.next()?.parse::<u64>().ok()?;
    let _client = parts.next()?;
    let (result, status) = parts.next()?.split_once('/')?;
    let status = status.parse::<u16>().ok()?;
    let bytes = parts.next()?.parse::<u64>().ok()?;
    let method = parts.next()?;
    let url = parts.next()?;
    let _user = parts.next()?;
    let _peer = parts.next()?;
    let kind = parts.next().unwrap_or("-");
    let (host, path) = site_and_path(method, url);
    let mut fetch = || fetch_token(parts.next());
    let (sf_mode, sf_user, sf_dest) = (fetch(), fetch(), fetch());
    let mut entry = json!({
        "t": time,
        "ms": elapsed,
        "method": cut(method, 16),
        "host": cut(host, MAX_HOST),
        "path": cut(&without_secrets(path), MAX_PATH),
        "status": status,
        "result": cut(result, 32),
        "bytes": bytes,
        "type": cut(kind, MAX_TYPE),
    });
    // Only these three headers are kept, and only when present: an old Hub reads the entry as before.
    for (key, value) in [
        ("sf_mode", sf_mode),
        ("sf_user", sf_user),
        ("sf_dest", sf_dest),
    ] {
        if let Some(value) = value {
            entry[key] = json!(value);
        }
    }
    Some(entry)
}

/// A Sec-Fetch value (`navigate`, `?1`, `document`): a short token of letters, digits, `-` and `?`.
/// A program can send any text in these headers, so anything else is dropped.
fn fetch_token(token: Option<&str>) -> Option<&str> {
    token.filter(|t| {
        t.len() <= 24
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'?')
            && *t != "-"
    })
}

/// The site and the path of a URL, without the user name and password in it and without the query.
pub(crate) fn site_and_path<'a>(method: &str, url: &'a str) -> (&'a str, &'a str) {
    // A tunnel is asked for as `host:port`.
    if method == "CONNECT" {
        return (url, "");
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // The authority ends at the first `/`, `?` or `#`; `host?x=1` has no path.
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(at) if rest[at..].starts_with('/') => rest.split_at(at),
        Some(at) => (&rest[..at], "/"),
        None => (rest, "/"),
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let path = path.split(['?', '#']).next().unwrap_or(path);
    (host, path)
}

/// What follows a segment naming one of these is a token, however harmless it looks.
const TOKEN_FOLLOWS: [&str; 11] = [
    "reset",
    "token",
    "verif",
    "confirm",
    "invit",
    "activat",
    "passw",
    "session",
    "auth",
    "recover",
    "unsubscri",
];
/// The same, for words too short to look for inside others.
const TOKEN_FOLLOWS_WORDS: [&str; 6] = ["key", "code", "join", "magic", "secret", "login"];

/// The only words kept in a segment that names a token. A word merely containing a marker
/// (`resetabcdef`) may be the token itself.
const MARKER_PAGES: [&str; 22] = [
    "reset",
    "token",
    "verify",
    "verification",
    "confirm",
    "invite",
    "invitation",
    "activate",
    "activation",
    "password",
    "passwd",
    "session",
    "auth",
    "recover",
    "recovery",
    "unsubscribe",
    "key",
    "code",
    "join",
    "magic",
    "secret",
    "login",
];

/// The path with every part that could be a token replaced by `*`: reset and invitation links carry
/// theirs in the path. Only segments that plainly are page names or numbers are kept, which is
/// enough for the Hub to find the contest and for an organizer to see which page was opened.
// shortcut: a token of short lowercase words under a harmless name still passes; send paths of
// known sites only if a real site makes such links.
fn without_secrets(path: &str) -> String {
    let mut hide_rest = false;
    let segments: Vec<&str> = path
        .split('/')
        .map(|segment| {
            if segment.is_empty() {
                return segment;
            }
            if hide_rest {
                return "*";
            }
            let lower = segment.to_ascii_lowercase();
            let words = || lower.split(['-', '_', '.', '+']);
            hide_rest = words().any(names_a_token);
            // A marker with anything attached (`reset-123456`) may carry the token itself.
            if plain(segment) && (!hide_rest || words().all(|word| MARKER_PAGES.contains(&word))) {
                segment
            } else {
                "*"
            }
        })
        .collect();
    segments.join("/")
}

fn names_a_token(word: &str) -> bool {
    TOKEN_FOLLOWS_WORDS.contains(&word) || TOKEN_FOLLOWS.iter().any(|marker| word.contains(marker))
}

/// A number, or short words joined by `-`, `_`, `.` or `+`: `contest`, `2285`, `B1`,
/// `collections.html`, `Binary_search`. Anything else, percent escapes and `;jsessionid=` included,
/// is not.
fn plain(segment: &str) -> bool {
    segment.len() <= 48
        && segment.split(['-', '_', '.', '+']).all(|word| {
            let digits = word.bytes().all(|b| b.is_ascii_digit());
            let short = word.len() <= 4 && word.bytes().all(|b| b.is_ascii_alphanumeric());
            // Random tokens mix cases in the middle or run long; words do neither.
            let letters = word.len() <= 16
                && word.bytes().all(|b| b.is_ascii_alphabetic())
                && (word.bytes().skip(1).all(|b| b.is_ascii_lowercase())
                    || word.bytes().all(|b| b.is_ascii_uppercase()));
            (digits && word.len() <= 10) || short || letters
        })
}

/// At most `longest` bytes, cut on a character boundary: the queue limit is in bytes.
fn cut(text: &str, longest: usize) -> String {
    let mut end = text.len().min(longest);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Splits entries into events that stay under the queue's payload limit, however the text is
/// escaped in JSON.
fn batches(entries: Vec<Value>) -> Vec<Vec<Value>> {
    let mut all = Vec::new();
    let mut batch = Vec::new();
    let mut size = 0;
    for entry in entries {
        let length = entry.to_string().len() + 1;
        if !batch.is_empty()
            && (batch.len() == ENTRIES_PER_EVENT || size + length > MAX_EVENT_BYTES)
        {
            all.push(std::mem::take(&mut batch));
            size = 0;
        }
        size += length;
        batch.push(entry);
    }
    if !batch.is_empty() {
        all.push(batch);
    }
    all
}

/// Reads the lines added to a log, from where the last read stopped.
pub struct Tail {
    path: PathBuf,
    offset: u64,
    /// The identity of the log file, to see a rotation that left a longer file.
    #[cfg(unix)]
    inode: Option<u64>,
    /// Lines from before this time (seconds since 1970) are from an earlier boot.
    since: i64,
}

impl Tail {
    pub fn new(path: PathBuf, offset: u64, since: i64) -> Self {
        Self {
            path,
            offset,
            #[cfg(unix)]
            inode: None,
            since,
        }
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The entries of the lines added since the last call, at most a round's worth. A line that is
    /// not finished yet waits for the next call. A log that got shorter was rotated and is read
    /// again from its start.
    pub fn read_new(&mut self) -> std::io::Result<Vec<Value>> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if self.inode.is_some_and(|inode| inode != meta.ino()) {
                self.offset = 0;
            }
            self.inode = Some(meta.ino());
        }
        if meta.len() < self.offset {
            self.offset = 0;
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut chunk = Vec::new();
        file.take(READ_PER_ROUND).read_to_end(&mut chunk)?;
        let Some(end) = chunk.iter().rposition(|&byte| byte == b'\n') else {
            // A whole round without a line end is not a log line: skip it, or the tail would
            // stall on it for ever.
            if chunk.len() as u64 == READ_PER_ROUND {
                self.offset += READ_PER_ROUND;
            }
            return Ok(Vec::new());
        };
        self.offset += end as u64 + 1;
        let text = String::from_utf8_lossy(&chunk[..end]);
        let mut entries = Vec::new();
        for line in text.lines() {
            if let Some(entry) = parse_line(line)
                && entry["t"].as_i64().unwrap_or(0) >= self.since
            {
                entries.push(entry);
            }
        }
        Ok(entries)
    }
}

/// Follows the log for ever: every `interval` the new entries go to `events` in batches, and the
/// place reached is written to `state` so a restart of the agent does not send them twice.
pub fn follow(
    log: &Path,
    state: &Path,
    since: i64,
    events: &Arc<dyn EventSink>,
    interval: Duration,
) {
    let offset = std::fs::read_to_string(state)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0);
    let mut tail = Tail::new(log.to_owned(), offset, since);
    // Batches read but not queued yet, oldest first. Nothing new is read while there are some, so
    // an entry is neither lost nor queued twice.
    let mut waiting: std::collections::VecDeque<Vec<Value>> = std::collections::VecDeque::new();
    loop {
        if waiting.is_empty() {
            match tail.read_new() {
                Ok(entries) => waiting.extend(batches(entries)),
                Err(error) => tracing::warn!("cannot read the proxy log: {error}"),
            }
        }
        let mut progressed = false;
        while let Some(batch) = waiting.front() {
            if let Err(error) = events.send(EventKind::Network, json!({ "entries": batch })) {
                tracing::warn!("network entries could not be queued: {error}");
                break;
            }
            waiting.pop_front();
            progressed = true;
        }
        // The place is kept only when everything read has been queued, so a restart cannot skip
        // entries that were still waiting.
        if progressed
            && waiting.is_empty()
            && let Err(error) = std::fs::write(state, tail.offset().to_string())
        {
            tracing::warn!("cannot remember how far the log was read: {error}");
        }
        std::thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const GET: &str = "1763312345.123    456 10.0.2.15 TCP_MISS/200 1234 GET \
                       https://user:pw@codeforces.com/contest/2285/submit?csrf_token=SECRET - \
                       HIER_DIRECT/1.2.3.4 text/html";

    #[test]
    fn a_get_gives_the_site_and_the_path_but_no_query_and_no_user() {
        let entry = parse_line(GET).unwrap();
        assert_eq!(entry["t"], 1_763_312_345);
        assert_eq!(entry["ms"], 456);
        assert_eq!(entry["method"], "GET");
        assert_eq!(entry["host"], "codeforces.com");
        assert_eq!(entry["path"], "/contest/2285/submit");
        assert_eq!(entry["status"], 200);
        assert_eq!(entry["result"], "TCP_MISS");
        assert_eq!(entry["bytes"], 1234);
        assert_eq!(entry["type"], "text/html");
        let text = entry.to_string();
        assert!(!text.contains("SECRET") && !text.contains("pw@"));
    }

    #[test]
    fn the_fetch_headers_are_kept_when_sent_and_junk_is_dropped() {
        let line = |tail: &str| format!("{GET} {tail}");
        let entry = parse_line(&line("navigate ?1 document")).unwrap();
        assert_eq!(
            (&entry["sf_mode"], &entry["sf_user"], &entry["sf_dest"]),
            (&json!("navigate"), &json!("?1"), &json!("document"))
        );
        let entry = parse_line(&line("- - -")).unwrap();
        assert!(entry.get("sf_mode").is_none() && entry.get("sf_dest").is_none());
        let entry = parse_line(&line("cors - \"x;y\"")).unwrap();
        assert_eq!(entry["sf_mode"], "cors");
        assert!(entry.get("sf_user").is_none() && entry.get("sf_dest").is_none());
        assert!(parse_line(GET).unwrap().get("sf_mode").is_none());
    }

    #[test]
    fn a_tunnel_and_a_refusal_are_entries_too() {
        let tunnel = "1763312346.001 5000 10.0.2.15 TCP_TUNNEL/200 8000 CONNECT \
                      codeforces.com:443 - HIER_DIRECT/1.2.3.4 -";
        let entry = parse_line(tunnel).unwrap();
        assert_eq!(entry["host"], "codeforces.com:443");
        assert_eq!(entry["path"], "");
        assert_eq!(entry["result"], "TCP_TUNNEL");

        let refused = "1763312347.500 0 10.0.2.15 TCP_DENIED/403 3900 GET \
                       http://docs.python.org/3/ - HIER_NONE/- text/html";
        let entry = parse_line(refused).unwrap();
        assert_eq!(entry["host"], "docs.python.org");
        assert_eq!(entry["status"], 403);
        assert_eq!(entry["result"], "TCP_DENIED");
    }

    #[test]
    fn a_line_that_is_not_a_log_line_is_left_out() {
        assert!(parse_line("").is_none());
        assert!(parse_line("not a log line at all").is_none());
        assert!(parse_line("1763312345.1 1 a TCP_MISS 1 GET http://x/ - - -").is_none());
    }

    #[test]
    fn long_values_are_cut() {
        let long = "a".repeat(500);
        let path = "page/".repeat(100);
        let line = format!("1.0 1 c TCP_MISS/200 1 GET http://{long}.com/{path} - - {long}");
        let entry = parse_line(&line).unwrap();
        assert_eq!(entry["host"].as_str().unwrap().len(), MAX_HOST);
        assert_eq!(entry["path"].as_str().unwrap().len(), MAX_PATH);
        assert_eq!(entry["type"].as_str().unwrap().len(), MAX_TYPE);
    }

    #[test]
    fn the_tail_gives_each_line_once_and_waits_for_an_unfinished_one() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("access.log");
        let mut tail = Tail::new(log.clone(), 0, 0);
        assert_eq!(tail.read_new().unwrap().len(), 0, "no log yet");

        let mut file = File::create(&log).unwrap();
        writeln!(file, "{GET}").unwrap();
        write!(file, "1763312346.001 5000 10.0.2.15 TCP_TUNNEL/200").unwrap();
        assert_eq!(tail.read_new().unwrap().len(), 1);
        assert_eq!(tail.read_new().unwrap().len(), 0);

        writeln!(
            file,
            " 8000 CONNECT codeforces.com:443 - HIER_DIRECT/1.2.3.4 -"
        )
        .unwrap();
        let entries = tail.read_new().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["method"], "CONNECT");
    }

    #[test]
    fn lines_from_before_the_boot_are_skipped_and_a_rotated_log_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("access.log");
        std::fs::write(&log, format!("{GET}\n{GET}\n")).unwrap();
        let mut tail = Tail::new(log.clone(), 0, 1_763_312_346);
        assert_eq!(tail.read_new().unwrap().len(), 0, "older than the boot");

        std::fs::write(
            &log,
            "1763312400.000 1 c TCP_MISS/200 1 GET http://a.org/ - - -\n",
        )
        .unwrap();
        assert_eq!(
            tail.read_new().unwrap().len(),
            1,
            "a shorter log starts over"
        );
    }

    struct Recorded(std::sync::Mutex<Vec<Value>>);

    impl EventSink for Recorded {
        fn send(&self, kind: EventKind, payload: Value) -> Result<(), String> {
            assert_eq!(kind, EventKind::Network);
            self.0.lock().unwrap().push(payload);
            Ok(())
        }
    }

    #[test]
    fn long_text_is_cut_in_bytes_and_batches_stay_under_the_queue_limit() {
        let cut_text = cut(&"\u{e9}".repeat(100), 81);
        assert_eq!(cut_text.len(), 80);
        let long = "\u{1}".repeat(MAX_HOST);
        let entry = parse_line(&format!(
            "1.0 1 c TCP_MISS/200 1 GET http://{long}/page - - -"
        ))
        .unwrap();
        let all = batches(vec![entry; 100]);
        assert!(all.len() > 1);
        for batch in all {
            let size = json!({ "entries": batch }).to_string().len();
            assert!(size <= 16 * 1024, "{size}");
        }
    }

    #[test]
    fn a_rotated_longer_log_and_a_line_without_end_do_not_stall_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("access.log");
        std::fs::write(&log, format!("{GET}\n")).unwrap();
        let mut tail = Tail::new(log.clone(), 0, 0);
        assert_eq!(tail.read_new().unwrap().len(), 1);
        // Rotation: a new, longer file.
        // The old file is kept (renamed) so its inode cannot be handed to the new one.
        std::fs::rename(&log, dir.path().join("access.log.1")).unwrap();
        std::fs::write(&log, format!("{GET}\n{GET}\n{GET}\n")).unwrap();
        assert_eq!(tail.read_new().unwrap().len(), 3);

        let junk = dir.path().join("junk.log");
        std::fs::write(&junk, vec![b'x'; 70_000]).unwrap();
        let mut tail = Tail::new(junk.clone(), 0, 0);
        assert_eq!(tail.read_new().unwrap().len(), 0);
        assert_eq!(tail.offset(), READ_PER_ROUND);
    }

    #[test]
    fn a_url_with_a_query_and_no_path_keeps_the_query_out_of_the_host() {
        let line = "1.0 1 c TCP_MISS/200 1 GET http://a.org?token=SECRET - - -";
        let entry = parse_line(line).unwrap();
        assert_eq!(entry["host"], "a.org");
        assert_eq!(entry["path"], "/");
    }

    #[test]
    fn a_token_in_the_path_is_never_sent() {
        for (path, sent) in [
            ("/reset/Zk3vQ9aLmP0xT7", "/reset/*"),
            ("/reset-password/abc/def", "/reset-password/*/*"),
            ("/password_reset/correcthorse", "/password_reset/*"),
            ("/enter/verify/123456", "/enter/verify/*"),
            ("/api/key/abcd", "/api/key/*"),
            ("/api/key+download/123456", "/api/*/*"),
            ("/reset-123456", "/*"),
            ("/token-abc/page", "/*/*"),
            ("/a/reset123456", "/a/*"),
            ("/resetabcdef", "/*"),
            ("/login/abcd", "/login/*"),
            ("/d/1a2B3c4D5e6F", "/d/*"),
            ("/u/9f86d081884c7d659a2feaa0c55ad015", "/u/*"),
            ("/f/550e8400-e29b-41d4-a716-446655440000", "/f/*"),
            ("/s/qwertyuiopasdfghjklz", "/s/*"),
            ("/x/QmFzZTY0IQ%3D%3D", "/x/*"),
            ("/page;jsessionid=ABC123DEF", "/*"),
            ("/reset/Zk3vQ9aLmP0xT7?x=SECRET#SECRET", "/reset/*"),
            ("/help#access_token=SECRET", "/help"),
        ] {
            let line = format!("1.0 1 c TCP_MISS/200 1 GET https://a.org{path} - - -");
            assert_eq!(parse_line(&line).unwrap()["path"], sent, "{path}");
        }
    }

    #[test]
    fn the_pages_the_hub_and_the_organizer_read_stay_readable() {
        for path in [
            "/",
            "/contest/2285/submit",
            "/contest/1900/problem/B1",
            "/problemset/problem/4/A",
            "/gym/104000/my",
            "/3/library/collections.html",
            "/w/cpp/container/priority_queue",
            "/complete/search",
            "/squid-internal-static/icons/SN.png",
        ] {
            assert_eq!(without_secrets(path), path);
        }
        // A group's code is starred, the contest number after it stays.
        assert_eq!(
            without_secrets("/group/MWSDmqGsZm/contest/219158"),
            "/group/*/contest/219158"
        );
    }

    #[test]
    fn follow_sends_batches_and_remembers_the_place() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("access.log");
        let state = dir.path().join("offset");
        let lines = format!("{GET}\n").repeat(ENTRIES_PER_EVENT + 5);
        std::fs::write(&log, lines).unwrap();
        let sink = Arc::new(Recorded(std::sync::Mutex::new(Vec::new())));
        let events: Arc<dyn EventSink> = sink.clone();
        let (log2, state2) = (log.clone(), state.clone());
        std::thread::spawn(move || follow(&log2, &state2, 0, &events, Duration::from_millis(10)));
        for _ in 0..200 {
            if sink.0.lock().unwrap().len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = sink.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[0]["entries"].as_array().unwrap().len(),
            ENTRIES_PER_EVENT
        );
        assert_eq!(sent[1]["entries"].as_array().unwrap().len(), 5);
        std::thread::sleep(Duration::from_millis(50));
        let saved: u64 = std::fs::read_to_string(&state)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(saved, std::fs::metadata(&log).unwrap().len());
    }
}

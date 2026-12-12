//! The ICAP server: takes connections from Squid, hands each message to the rule, answers
//! "unchanged". It listens on the machine itself only.

use std::io::{BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::icap::{self, IcapRequest};
use crate::{
    Error, EventSink, Output, Request, Response, Rule, parse_request_head, parse_response_head,
};

const MAX_CONNECTIONS: usize = 64;
/// Squid keeps connections open between messages, so this only ends a connection that went silent.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Wait after a failed `accept` (out of file descriptors, say) so the loop does not spin.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);
/// How often the rule is asked what it holds when no traffic comes.
const IDLE_TICK: Duration = Duration::from_secs(2);

/// Counts a connection while it lives, also when its thread panics.
struct ConnectionSlot(Arc<Shared>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A rule or sink that panicked in another thread must not silence the others for good.
fn locked<T: ?Sized>(mutex: &Mutex<Box<T>>) -> MutexGuard<'_, Box<T>> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Shared {
    rule: Mutex<Box<dyn Rule>>,
    sink: Mutex<Box<dyn Write + Send>>,
    events: Box<dyn EventSink>,
    connections: AtomicUsize,
}

/// Serves until the process is stopped. Each note the rule makes is written to `sink` after
/// `prefix`, so it can be told apart on a port that carries other text. Each event goes to
/// `events`.
pub fn serve(
    listener: &TcpListener,
    rule: Box<dyn Rule>,
    sink: Box<dyn Write + Send>,
    events: Box<dyn EventSink>,
    prefix: &'static str,
) -> Result<(), Error> {
    let shared = Arc::new(Shared {
        rule: Mutex::new(rule),
        sink: Mutex::new(sink),
        events,
        connections: AtomicUsize::new(0),
    });
    let ticker = Arc::clone(&shared);
    let started = std::thread::Builder::new().spawn(move || {
        loop {
            std::thread::sleep(IDLE_TICK);
            let outputs = locked(&ticker.rule).on_idle();
            handle_outputs(&ticker, prefix, outputs);
        }
    });
    if let Err(error) = started {
        tracing::warn!("the idle timer cannot be started: {error}");
    }
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!("a connection failed: {error}");
                std::thread::sleep(ACCEPT_PAUSE);
                continue;
            }
        };
        if shared.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            shared.connections.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let shared = Arc::clone(&shared);
        let slot = ConnectionSlot(Arc::clone(&shared));
        let spawned = std::thread::Builder::new().spawn(move || {
            let _slot = slot;
            if let Err(error) = handle(stream, &shared, prefix) {
                tracing::debug!("connection ended: {error}");
                // Only an observation machine has anywhere to write this.
                let note = serde_json::json!({"event": "icap_error", "error": error.to_string()});
                write_note(&shared, prefix, &note.to_string());
            }
        });
        // On failure the closure, and with it the slot, is dropped: the count is released.
        if let Err(error) = spawned {
            tracing::warn!("a connection thread cannot be started: {error}");
        }
    }
    Ok(())
}

fn handle(stream: TcpStream, shared: &Shared, prefix: &str) -> Result<(), Error> {
    let timeout = Some(IDLE_TIMEOUT);
    let io = |source| Error::Io {
        context: "setting up a connection",
        source,
    };
    stream.set_read_timeout(timeout).map_err(io)?;
    stream.set_write_timeout(timeout).map_err(io)?;
    let mut writer = stream.try_clone().map_err(io)?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut trace = |what: &str| {
            let note = serde_json::json!({"event": "icap_read", "what": what});
            write_note(shared, prefix, &note.to_string());
        };
        let mut request = match icap::read_request(&mut reader, &mut trace) {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(()),
            Err(error) => {
                // The proxy's own `bypass` setting lets the traffic go on without us. A silent
                // connection that timed out is just closed, not answered with a 500.
                if !is_timeout(&error) {
                    let _ = icap::write_error(&mut writer);
                }
                return Err(error);
            }
        };
        let had_preview = request.preview;
        if needs_full_form_body(&request) {
            icap::write_continue(&mut writer)?;
            request.preview = false;
            request.body_truncated = false;
            icap::read_chunked(&mut reader, &mut request, &mut trace)?;
        }
        let note = serde_json::json!({
            "event": "icap",
            "method": request.method,
            "preview": had_preview,
            "allow_204": request.allow_204,
            "body_bytes": request.body.len(),
            "body_cut": request.body_truncated,
        });
        write_note(shared, prefix, &note.to_string());
        let outputs = match request.method.as_str() {
            "OPTIONS" => {
                icap::write_options(&mut writer, &request.uri)?;
                continue;
            }
            "REQMOD" | "RESPMOD" => outputs_for(&request, shared),
            _ => {
                icap::write_error(&mut writer)?;
                continue;
            }
        };
        handle_outputs(shared, prefix, outputs);
        icap::write_unchanged(&mut writer, &request)?;
    }
}

fn needs_full_form_body(request: &IcapRequest) -> bool {
    if request.method != "REQMOD" {
        return false;
    }
    // A completed preview (or non-preview message) must not receive `100 Continue`.
    if !request.preview || !request.body_truncated {
        return false;
    }
    // A preview that already filled the retention buffer cannot gain more bytes by continuing.
    if request.body.len() >= icap::MAX_KEPT_BODY {
        return false;
    }
    let Some(head) = parse_request_head(&request.req_head) else {
        return false;
    };
    if head.method != "POST" {
        return false;
    }
    let media_type = head
        .header("content-type")
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    if !media_type.eq_ignore_ascii_case("application/x-www-form-urlencoded")
        && !media_type.eq_ignore_ascii_case("multipart/form-data")
    {
        return false;
    }
    let content_length = head
        .header("content-length")
        .and_then(|value| value.trim().parse::<usize>().ok());
    // Large uploads beyond the read budget keep their preview `204` instead of failing mid-stream.
    if content_length.is_some_and(|len| len > icap::MAX_BODY_READ) {
        return false;
    }
    // Without `Allow: 204`, we must echo the complete body; decline continuation unless we know it fits.
    request.allow_204 || content_length.is_some_and(|len| len <= icap::MAX_KEPT_BODY)
}

fn is_timeout(error: &Error) -> bool {
    matches!(error, Error::Io { source, .. }
        if matches!(source.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

fn outputs_for(message: &IcapRequest, shared: &Shared) -> Vec<Output> {
    let mut rule = locked(&shared.rule);
    let Some(request_head) = parse_request_head(&message.req_head) else {
        return Vec::new();
    };
    if message.method == "REQMOD" {
        let request = Request {
            head: request_head,
            body: message.body.clone(),
            body_truncated: message.body_truncated,
        };
        return rule.on_request(&request);
    }
    let Some(head) = parse_response_head(&message.res_head) else {
        return Vec::new();
    };
    let response = Response {
        status: head.status,
        head,
        body: message.body.clone(),
        body_truncated: message.body_truncated,
    };
    rule.on_response(&request_head, &response)
}

fn handle_outputs(shared: &Shared, prefix: &str, outputs: Vec<Output>) {
    for output in outputs {
        match output {
            Output::Note(line) => write_note(shared, prefix, &line),
            Output::Event { kind, payload } => {
                if let Err(error) = shared.events.send(kind, payload) {
                    tracing::warn!("an event could not be queued: {error}");
                }
            }
        }
    }
}

fn write_note(shared: &Shared, prefix: &str, line: &str) {
    let mut sink = locked(&shared.sink);
    if let Err(error) = writeln!(sink, "{prefix}{line}").and_then(|()| sink.flush()) {
        tracing::warn!("cannot write what was observed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use super::*;
    use crate::{EventKind, EventSink, NoEvents, Observer, Output, Request, Response, Rule};

    #[test]
    fn only_a_timeout_is_closed_without_an_answer() {
        let io = |kind| Error::Io {
            context: "test",
            source: std::io::Error::from(kind),
        };
        assert!(is_timeout(&io(std::io::ErrorKind::WouldBlock)));
        assert!(is_timeout(&io(std::io::ErrorKind::TimedOut)));
        assert!(!is_timeout(&io(std::io::ErrorKind::InvalidData)));
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn read_reply(stream: &mut TcpStream) -> String {
        let mut reply = Vec::new();
        let mut byte = [0u8; 1];
        while !reply.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            reply.push(byte[0]);
        }
        String::from_utf8(reply).unwrap()
    }

    #[test]
    fn answers_options_and_says_unchanged_for_a_login_while_noting_its_shape() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Capture::default();
        let sink = seen.clone();
        std::thread::spawn(move || {
            serve(
                &listener,
                Box::new(Observer),
                Box::new(sink),
                Box::new(NoEvents),
                "CKCAP ",
            )
        });

        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .write_all(
                b"OPTIONS icap://127.0.0.1/reqmod ICAP/1.0\r\nEncapsulated: null-body=0\r\n\r\n",
            )
            .unwrap();
        let options = read_reply(&mut stream);
        assert!(options.starts_with("ICAP/1.0 200 OK"));
        assert!(options.contains("Methods: REQMOD"));

        let head = "POST https://codeforces.com/enter HTTP/1.1\r\n\
                    Content-Type: application/x-www-form-urlencoded\r\n\r\n";
        let body = "password=hunter2&handleOrEmail=ana";
        let message = format!(
            "REQMOD icap://127.0.0.1/reqmod ICAP/1.0\r\nAllow: 204\r\nPreview: 4096\r\n\
             Encapsulated: req-hdr=0, req-body={}\r\n\r\n{head}{:x}\r\n{body}\r\n0; ieof\r\n\r\n",
            head.len(),
            body.len()
        );
        stream.write_all(message.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 204"));

        // The same connection carries the next message.
        stream.write_all(message.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 204"));

        let written = String::from_utf8(seen.0.lock().unwrap().clone()).unwrap();
        // Each message also leaves a line about the ICAP exchange itself.
        assert_eq!(written.matches(r#""event":"request""#).count(), 2);
        assert_eq!(written.matches(r#""event":"icap""#).count(), 3);
        assert!(written.starts_with("CKCAP {"));
        assert!(written.contains(r#""fields":["password","handleOrEmail"]"#));
        assert!(!written.contains("hunter2"));
    }

    #[test]
    fn a_broken_message_gets_an_error_reply_and_the_server_goes_on() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            serve(
                &listener,
                Box::new(Observer),
                Box::new(Capture::default()),
                Box::new(NoEvents),
                "",
            )
        });
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(b"nonsense\r\n\r\n").unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 500"));

        let mut again = TcpStream::connect(address).unwrap();
        again
            .write_all(b"OPTIONS icap://x/respmod ICAP/1.0\r\nEncapsulated: null-body=0\r\n\r\n")
            .unwrap();
        assert!(read_reply(&mut again).contains("Methods: RESPMOD"));
    }

    struct Recorded(Arc<Mutex<Vec<(EventKind, serde_json::Value)>>>);

    impl EventSink for Recorded {
        fn send(&self, kind: EventKind, payload: serde_json::Value) -> Result<(), String> {
            self.0.lock().unwrap().push((kind, payload));
            Ok(())
        }
    }

    /// A rule that says "login" for every POST to /enter, to check the way an event travels.
    struct LoginOnEnter;

    impl Rule for LoginOnEnter {
        fn on_request(&mut self, request: &Request) -> Vec<Output> {
            if request.head.method == "POST" && request.head.path() == "/enter" {
                let payload = serde_json::json!({ "username": "ana", "platform": "test" });
                return vec![Output::Event {
                    kind: EventKind::Login,
                    payload,
                }];
            }
            Vec::new()
        }

        fn on_response(&mut self, _request: &crate::Head, _response: &Response) -> Vec<Output> {
            Vec::new()
        }
    }

    #[test]
    fn an_event_from_a_rule_reaches_the_event_sink() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Recorded(Arc::clone(&events));
        std::thread::spawn(move || {
            serve(
                &listener,
                Box::new(LoginOnEnter),
                Box::new(Capture::default()),
                Box::new(sink),
                "",
            )
        });
        let head = "POST https://example.org/enter HTTP/1.1

";
        let message = format!(
            "REQMOD icap://x/reqmod ICAP/1.0
Allow: 204
Encapsulated: req-hdr=0, null-body={}

{head}",
            head.len()
        );
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(message.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 204"));
        let seen = events.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, EventKind::Login);
        assert_eq!(seen[0].1["username"], "ana");
    }

    #[test]
    fn requests_full_urlencoded_form_after_preview_truncation() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Capture::default();
        let sink = seen.clone();
        std::thread::spawn(move || {
            serve(
                &listener,
                Box::new(Observer),
                Box::new(sink),
                Box::new(NoEvents),
                "",
            )
        });

        let pad = "a".repeat(50 * 1024);
        let body = format!("pad={pad}&handleOrEmail=ana&password=hunter2");
        let (preview, rest) = body.split_at(48 * 1024);
        let head = "POST https://codeforces.com/enter HTTP/1.1\r\n\
                    Content-Type: application/x-www-form-urlencoded; charset=UTF-8\r\n\r\n";
        let reqmod = format!(
            "REQMOD icap://127.0.0.1/reqmod ICAP/1.0\r\nAllow: 204\r\nPreview: 49152\r\n\
             Encapsulated: req-hdr=0, req-body={}\r\n\r\n{head}{:x}\r\n{preview}\r\n0\r\n\r\n",
            head.len(),
            preview.len()
        );

        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(reqmod.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 100 Continue"));

        let remainder = format!("{:x}\r\n{rest}\r\n0\r\n\r\n", rest.len());
        stream.write_all(remainder.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 204"));

        let written = String::from_utf8(seen.0.lock().unwrap().clone()).unwrap();
        assert!(written.contains(r#""fields":["pad","handleOrEmail","password"]"#));
        assert!(written.contains(r#""body_cut":false"#));
        assert!(!written.contains("hunter2"));
    }

    #[test]
    fn requests_full_multipart_form_after_preview_truncation_and_skips_json() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Capture::default();
        let sink = seen.clone();
        std::thread::spawn(move || {
            serve(
                &listener,
                Box::new(Observer),
                Box::new(sink),
                Box::new(NoEvents),
                "",
            )
        });

        let pad = "b".repeat(50 * 1024);
        let body = format!(
            "--b\r\nContent-Disposition: form-data; name=\"pad\"\r\n\r\n{pad}\r\n\
             --b\r\nContent-Disposition: form-data; name=\"action\"\r\n\r\nsubmit\r\n--b--\r\n"
        );
        let (preview, rest) = body.split_at(48 * 1024);
        let head = format!(
            "POST https://codeforces.com/contest/1/submit HTTP/1.1\r\n\
             Content-Type: multipart/form-data; boundary=b\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let reqmod = format!(
            "REQMOD icap://127.0.0.1/reqmod ICAP/1.0\r\nPreview: 49152\r\n\
             Encapsulated: req-hdr=0, req-body={}\r\n\r\n{head}{:x}\r\n{preview}\r\n0\r\n\r\n",
            head.len(),
            preview.len()
        );

        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(reqmod.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 100 Continue"));

        let remainder = format!("{:x}\r\n{rest}\r\n0\r\n\r\n", rest.len());
        stream.write_all(remainder.as_bytes()).unwrap();
        let reply = read_reply(&mut stream);
        assert!(reply.starts_with("ICAP/1.0 200 OK"));
        let mut rest_echo = Vec::new();
        let mut byte = [0u8; 1];
        while !rest_echo.ends_with(b"\r\n0\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            rest_echo.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&rest_echo).contains("name=\"action\""));

        // A non-form POST does not trigger 100 Continue.
        let json_head =
            "POST https://vjudge.net/api HTTP/1.1\r\nContent-Type: application/json\r\n\r\n";
        let json_preview = format!(r#"{{"pad":"{}"}}"#, "c".repeat(48 * 1024));
        let json_reqmod = format!(
            "REQMOD icap://127.0.0.1/reqmod ICAP/1.0\r\nAllow: 204\r\nPreview: 49152\r\n\
             Encapsulated: req-hdr=0, req-body={}\r\n\r\n{json_head}{:x}\r\n{json_preview}\r\n0\r\n\r\n",
            json_head.len(),
            json_preview.len()
        );
        stream.write_all(json_reqmod.as_bytes()).unwrap();
        assert!(read_reply(&mut stream).starts_with("ICAP/1.0 204"));

        let written = String::from_utf8(seen.0.lock().unwrap().clone()).unwrap();
        assert!(written.contains(r#""fields":["pad","action"]"#));

        // Oversized forms without `Allow: 204` and uploads above `MAX_BODY_READ` stay on preview 204.
        for (allow, content_len) in [
            ("", 300 * 1024),
            ("Allow: 204\r\n", icap::MAX_BODY_READ + 1),
        ] {
            let big_head = format!(
                "POST https://codeforces.com/contest/1/submit HTTP/1.1\r\n\
                 Content-Type: multipart/form-data; boundary=b\r\nContent-Length: {content_len}\r\n\r\n"
            );
            let big_preview = "d".repeat(48 * 1024);
            let big_reqmod = format!(
                "REQMOD icap://127.0.0.1/reqmod ICAP/1.0\r\n{allow}Preview: 49152\r\n\
                 Encapsulated: req-hdr=0, req-body={}\r\n\r\n{big_head}{:x}\r\n{big_preview}\r\n0\r\n\r\n",
                big_head.len(),
                big_preview.len()
            );
            stream.write_all(big_reqmod.as_bytes()).unwrap();
            assert!(read_reply(&mut stream).starts_with("ICAP/1.0 204"));
        }
    }

    #[test]
    fn needs_full_form_body_checks_method_preview_and_content_type() {
        let make = |method: &str,
                    allow_204: bool,
                    preview: bool,
                    truncated: bool,
                    len: usize,
                    req_head: &[u8]| IcapRequest {
            method: method.to_string(),
            uri: "icap://127.0.0.1/reqmod".to_string(),
            allow_204,
            preview,
            req_head: req_head.to_vec(),
            res_head: Vec::new(),
            body: vec![b'x'; len],
            body_truncated: truncated,
        };
        let urlencoded = b"POST /enter HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded; charset=UTF-8\r\n\r\n";
        let multipart =
            b"POST /submit HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=b\r\n\r\n";
        let multipart_fits =
            b"POST /submit HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: 60000\r\n\r\n";
        let multipart_over_kept =
            b"POST /submit HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: 307200\r\n\r\n";
        let multipart_over_max =
            b"POST /submit HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: 17825792\r\n\r\n";
        let json = b"POST /api HTTP/1.1\r\nContent-Type: application/json\r\n\r\n";
        let get_req =
            b"GET /enter HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\n\r\n";

        assert!(needs_full_form_body(&make(
            "REQMOD", true, true, true, 100, urlencoded
        )));
        assert!(needs_full_form_body(&make(
            "REQMOD", true, true, true, 100, multipart
        )));
        assert!(needs_full_form_body(&make(
            "REQMOD",
            false,
            true,
            true,
            100,
            multipart_fits
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD", false, true, true, 100, multipart
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD",
            false,
            true,
            true,
            100,
            multipart_over_kept
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD",
            true,
            true,
            true,
            100,
            multipart_over_max
        )));
        assert!(!needs_full_form_body(&make(
            "RESPMOD", true, true, true, 100, urlencoded
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD", true, false, true, 100, urlencoded
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD", true, true, false, 100, urlencoded
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD",
            true,
            true,
            true,
            icap::MAX_KEPT_BODY,
            urlencoded
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD", true, true, true, 100, json
        )));
        assert!(!needs_full_form_body(&make(
            "REQMOD", true, true, true, 100, get_req
        )));
    }
}

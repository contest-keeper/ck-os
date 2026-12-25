use std::fs::{self, File, FileTimes};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use ck_agent_uplink::{Error, Executor, Queue, RecordingError, Uplink, recorder_state};
use ck_protocol::{
    AckResult, Action, Command, CommandAck, EventKind, FIRST_PREV_HASH, Heartbeat, RecorderState,
    RecordingMode, SignedCommand, StickId, Timestamp, Token, verify_chain,
};
use serde_json::json;
use tempfile::TempDir;

const TOKEN: &str = "the-stick-secret";

struct Captured {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Captured {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A tiny Hub: answers each connection with the next status and keeps what it was sent.
struct FakeHub {
    base: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

fn fake_hub(statuses: Vec<u16>) -> FakeHub {
    fake_hub_replies(
        statuses
            .into_iter()
            .map(|status| (status, Vec::new()))
            .collect(),
    )
}

fn fake_hub_replies(replies: Vec<(u16, Vec<u8>)>) -> FakeHub {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    thread::spawn(move || {
        for (status, body) in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut data = Vec::new();
            let mut buffer = [0_u8; 4096];
            let header_end = loop {
                let read = stream.read(&mut buffer).expect("read");
                data.extend_from_slice(&buffer[..read]);
                if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
                assert!(read > 0, "the request ended early");
            };
            let head = String::from_utf8_lossy(&data[..header_end]).into_owned();
            let mut lines = head.lines();
            let mut request = lines.next().expect("request line").split_whitespace();
            let method = request.next().expect("method").to_owned();
            let path = request.next().expect("path").to_owned();
            let headers: Vec<(String, String)> = lines
                .filter_map(|line| line.split_once(':'))
                .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
                .collect();
            let length: usize = headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or(0);
            while data.len() < header_end + length {
                let read = stream.read(&mut buffer).expect("read body");
                data.extend_from_slice(&buffer[..read]);
            }
            seen.lock().expect("lock").push(Captured {
                method,
                path,
                headers,
                body: data[header_end..header_end + length].to_vec(),
            });
            let location = if status == 307 {
                "Location: /unexpected-upload-recipient\r\n"
            } else {
                ""
            };
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{location}\r\n",
                body.len()
            );
            stream.write_all(reply.as_bytes()).expect("reply");
            stream.write_all(&body).expect("body");
        }
    });
    FakeHub { base, requests }
}

fn machine(root: &Path, url: &str) {
    let files = [
        (
            "etc/ck/config.json",
            format!(
                r#"{{"schema":1,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"{TOKEN}",
                    "team":" Team A ","site":"Lab 1","recording":{{"mode":"low"}},
                    "api":{{"url":"{url}","heartbeat_s":15}}}}"#
            ),
        ),
        (
            "etc/ck/image-version",
            "ck-os-base development\n".to_owned(),
        ),
        ("etc/ck/config.sha256", format!("{}\n", "ab".repeat(32))),
        ("proc/uptime", "123.45 400.00\n".to_owned()),
        ("proc/sys/kernel/hostname", "team-a-1\n".to_owned()),
        (
            "proc/sys/kernel/random/boot_id",
            "7f1d2c3e-0b4a-4c55-9a64-1d2e3f405162\n".to_owned(),
        ),
    ];
    for (path, content) in files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        fs::write(file, content).expect(path);
    }
}

fn time() -> Timestamp {
    "2026-11-12T10:00:00Z".parse().expect("time")
}

/// The request is version 2: the signature holds behind its own tag only, and not for a changed body.
fn assert_tagged(request: &Captured, key: &[u8; 32]) {
    use ck_protocol::{
        EVENT_SIGNATURE_DOMAIN, HEARTBEAT_SIGNATURE_DOMAIN, SIGNATURE_VERSION_HEADER,
        UPLOAD_START_SIGNATURE_DOMAIN,
    };
    let domain = match request.path.as_str() {
        "/api/v1/heartbeat" => HEARTBEAT_SIGNATURE_DOMAIN,
        "/api/v1/events" => EVENT_SIGNATURE_DOMAIN,
        "/api/v1/recordings" => UPLOAD_START_SIGNATURE_DOMAIN,
        other => panic!("no tag for {other}"),
    };
    assert_eq!(request.header(SIGNATURE_VERSION_HEADER), Some("2"));
    let signature = request
        .header(ck_protocol::SIGNATURE_HEADER)
        .expect("signature");
    assert!(ck_crypto::verify_tagged(
        domain,
        key,
        &request.body,
        signature
    ));
    for other in [
        HEARTBEAT_SIGNATURE_DOMAIN,
        EVENT_SIGNATURE_DOMAIN,
        UPLOAD_START_SIGNATURE_DOMAIN,
        b"",
    ] {
        assert_eq!(
            ck_crypto::verify_tagged(other, key, &request.body, signature),
            other == domain
        );
    }
    let mut changed = request.body.clone();
    changed[0] ^= 1;
    assert!(!ck_crypto::verify_tagged(domain, key, &changed, signature));
}

#[test]
fn session_switches_offline_traffic_to_the_starting_secrets_online_key() {
    use ck_protocol::{
        ENROL_SECRET_ID, KEY_HEADER, KEY_OFFLINE, KEY_ONLINE, SECRET_ID_HEADER, SESSION_PATH,
        SESSION_SIGNATURE_DOMAIN, SIGNATURE_HEADER, SessionReply, SessionRequest,
    };

    let next_secret = ck_crypto::generate_stick_token();
    let nonce = ck_crypto::generate_boot_nonce();
    let reply = SessionReply {
        next_secret: next_secret.clone(),
        next_secret_id: "next".to_owned(),
        boot_nonce: nonce.clone(),
        hub_time: time(),
    };
    let hub = fake_hub_replies(vec![
        (429, Vec::new()),
        (200, Vec::new()),
        (200, serde_json::to_vec(&reply).expect("reply")),
        (200, Vec::new()),
        (200, Vec::new()),
    ]);
    let dir = TempDir::new().expect("machine files");
    let root = dir.path();
    machine(root, &hub.base);
    let config_file = root.join("etc/ck/config.json");
    let config = fs::read(&config_file).expect("settings");
    let queue = Queue::open_system(root).expect("queue");
    let mut uplink = Uplink::load(root).expect("uplink");
    let attempt = std::time::Instant::now();
    assert!(matches!(
        uplink.maintain_session(Some(&queue), time(), attempt),
        Err(Error::Rejected(429))
    ));
    let offline = uplink.next_heartbeat(time(), RecorderState::Off);
    let url = uplink.url().expect("url");
    uplink.send(&url, &offline).expect("offline report");
    uplink
        .maintain_session(Some(&queue), time(), attempt + Duration::from_secs(59))
        .expect("wait for the retry");
    uplink
        .maintain_session(Some(&queue), time(), attempt + Duration::from_secs(60))
        .expect("session");
    let online = uplink.next_heartbeat(time(), RecorderState::Off);
    uplink.send(&url, &online).expect("online report");

    let mut restarted = Uplink::load(root).expect("same boot after process restart");
    restarted
        .maintain_session(Some(&queue), time(), attempt + Duration::from_secs(120))
        .expect("has already rotated");
    let resumed = restarted.next_heartbeat(time(), RecorderState::Off);
    restarted
        .send(&url, &resumed)
        .expect("online after restart");
    assert_eq!(fs::read(config_file).expect("settings"), config);

    let requests = hub.requests.lock().expect("requests");
    let (stick, boot) = uplink.identity();
    let starting = Token::new(TOKEN);
    let offline_key = ck_crypto::offline_boot_key(&starting, stick, boot);
    let online_key = ck_crypto::boot_key(&starting, &nonce, stick, boot).expect("boot key");
    for request in [&requests[0], &requests[2]] {
        assert_eq!(request.path, SESSION_PATH);
        let body: SessionRequest = serde_json::from_slice(&request.body).expect("session body");
        assert_eq!(body.secret_id, ENROL_SECRET_ID);
        assert!(ck_crypto::verify_tagged(
            SESSION_SIGNATURE_DOMAIN,
            starting.expose().as_bytes(),
            &request.body,
            request.header(SIGNATURE_HEADER).expect("session signature")
        ));
    }
    for (index, mode, key) in [
        (1, KEY_OFFLINE, &offline_key),
        (3, KEY_ONLINE, &online_key),
        (4, KEY_ONLINE, &online_key),
    ] {
        let request = &requests[index];
        assert_eq!(request.header(KEY_HEADER), Some(mode));
        assert_eq!(request.header(SECRET_ID_HEADER), Some(ENROL_SECRET_ID));
        let heartbeat: Heartbeat = serde_json::from_slice(&request.body).expect("heartbeat");
        assert!(
            heartbeat
                .capabilities
                .iter()
                .any(|name| name == ck_protocol::capability::SESSION)
        );
        assert_tagged(request, key.expose());
    }
}

fn files_under(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else if path.is_file() {
            found.push(path);
        }
    }
    found
}

#[test]
fn a_stale_staging_file_is_removed_when_the_agent_starts() {
    let hub = fake_hub(vec![]);
    let dir = TempDir::new().expect("machine files");
    let root = dir.path();
    machine(root, &hub.base);
    // After a reboot /run is empty, so nothing but CKSTATE holds the leftover.
    let runtime = root.join("run/ck-session");
    let uplink = Uplink::load(root).expect("uplink");
    let (stick, _) = uplink.identity();
    let secret = ck_agent_config::boot_secret_path(
        &ck_agent_config::Root::new(root),
        &ck_crypto::sha256_hex(&fs::read(root.join("etc/ck/config.json")).expect("settings")),
    )
    .with_extension("pending");
    let older = secret.with_file_name("older.pending");
    let signer = runtime.join(format!("{stick}-online.pending"));
    for stale in [&secret, &older, &signer] {
        fs::create_dir_all(stale.parent().expect("folder")).expect("folder");
        fs::write(stale, b"next\nsecret").expect("stale file");
    }
    Uplink::load(root).expect("restart");
    assert!(!secret.exists() && !older.exists() && !signer.exists());
}

#[test]
fn the_queue_stays_open_to_producers_while_an_old_boot_is_probed() {
    use ck_protocol::MAX_OFFLINE_BOOTS;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let (pushed, wait) = std::sync::mpsc::channel::<()>();
    let hub = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("probe request");
        let mut buffer = [0_u8; 8192];
        let _ = stream.read(&mut buffer);
        // The Hub answers only once a producer has added an event during the probe.
        let produced = wait.recv_timeout(Duration::from_secs(3)).is_ok();
        let body = br#"{"accepted":1}"#;
        let head = format!(
            "HTTP/1.1 200 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        produced
    });
    let dir = TempDir::new().expect("machine files");
    let root = dir.path();
    machine(root, &base);
    let queue = Queue::open_system(root).expect("queue");
    let mut uplink = Uplink::load(root).expect("uplink");
    let (stick, boot) = {
        let (stick, boot) = uplink.identity();
        (stick.clone(), boot.to_owned())
    };
    for i in 0..=MAX_OFFLINE_BOOTS {
        queue
            .push(
                &stick,
                &format!("archived-{i:02}"),
                EventKind::Login,
                json!({"handle":"test"}),
                time(),
            )
            .expect("old event");
        queue.archive((i + 1) as u64).expect("ingress receipt");
    }
    let producer = Queue::open_system(root).expect("second handle");
    let worker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        producer
            .push(&stick, &boot, EventKind::Message, json!({}), time())
            .expect("an event during the probe");
        let _ = pushed.send(());
    });
    let _ = uplink.maintain_session(Some(&queue), time(), std::time::Instant::now());
    worker.join().expect("producer");
    assert!(hub.join().expect("hub"), "the probe held the queue lock");
}

#[test]
#[allow(clippy::too_many_lines)] // Trace one credential across two boots and a separate uploader.
fn rotates_enrolment_and_keeps_offline_event_and_upload_authentication() {
    use ck_protocol::{
        ENROL_SECRET_ID, KEY_HEADER, KEY_OFFLINE, KEY_ONLINE, SECRET_ID_HEADER, SessionReply,
        SessionRequest,
    };

    let next = ck_crypto::generate_stick_token();
    let nonce = ck_crypto::generate_boot_nonce();
    let hub = fake_hub_replies(vec![
        recording_reply(200, &json!({"stick_id":"03c9f556"})),
        (503, Vec::new()),
        (
            200,
            serde_json::to_vec(&SessionReply {
                next_secret: next.clone(),
                next_secret_id: "second".to_owned(),
                boot_nonce: nonce.clone(),
                hub_time: time(),
            })
            .expect("session response"),
        ),
        (200, Vec::new()),
        recording_reply(
            200,
            &json!({"id": RECORDING_ID, "chunk_size": 1024, "next_chunk": 1, "complete": true}),
        ),
    ]);
    let dir = TempDir::new().expect("machine files");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "during_contest", None, None);
    apply_enrolment(root);
    let config_file = root.join("ck-config/config.json");
    let config = fs::read(&config_file).expect("settings");
    let hash = ck_crypto::sha256_hex(&config);
    let secret_file = ck_agent_config::boot_secret_path(&ck_agent_config::Root::new(root), &hash);
    let (_, starting) = ck_agent_config::read_boot_secret(&secret_file).expect("bootstrap token");

    let attempt = std::time::Instant::now();
    let queue = Queue::open_system(root).expect("queue");
    let mut first = Uplink::load(root).expect("enrolment");
    first.claim_enrolment().expect("claim");
    assert!(matches!(
        first.maintain_session(Some(&queue), time(), attempt),
        Err(Error::Rejected(503))
    ));
    let (stick, first_boot) = first.identity();
    let event = queue
        .push(
            stick,
            first_boot,
            EventKind::Message,
            json!({"text":"test"}),
            time(),
        )
        .expect("queued during first boot");
    let offline = ck_crypto::offline_boot_key(&starting, stick, first_boot);

    fs::remove_dir_all(root.join("run/ck-session")).expect("a reboot clears runtime state");
    fs::write(root.join("proc/sys/kernel/random/boot_id"), "another-boot")
        .expect("new kernel boot");
    let mut second = Uplink::load(root).expect("next boot");
    second
        .maintain_session(Some(&queue), time(), attempt)
        .expect("rotation");
    let url = second.events_url().expect("events URL");
    assert_eq!(second.flush(&queue, &url).expect("offline event"), 1);

    // The timer starts another process which reads its signer from /run.
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("recordings");
    fs::write(pending.join("screen-1.mkv"), b"fixture").expect("test clip");
    assert_eq!(
        Uplink::load(root)
            .expect("uploader")
            .upload_recordings()
            .expect("upload"),
        1
    );

    assert_eq!(fs::read(config_file).expect("ckconfig bytes"), config);
    assert_eq!(
        fs::read(root.join("etc/ck/config.json")).expect("applied config bytes"),
        config
    );
    assert_eq!(
        ck_agent_config::read_boot_secret(&secret_file).expect("next credential"),
        ("second".to_owned(), next)
    );
    // The boot nonce is on no disk at all. The old secret is only in the settings the image shipped.
    for path in files_under(root) {
        let bytes = fs::read(&path).expect("file contents");
        let may_hold_old = path.starts_with(root.join("etc"));
        let forbidden: &[&str] = if may_hold_old {
            &[&nonce]
        } else {
            &[starting.expose(), &nonce]
        };
        for forbidden in forbidden {
            assert!(
                !bytes
                    .windows(forbidden.len())
                    .any(|part| part == forbidden.as_bytes()),
                "{} holds a secret",
                path.display()
            );
        }
    }

    let requests = hub.requests.lock().expect("requests");
    let rotation: SessionRequest = serde_json::from_slice(&requests[2].body).expect("session");
    assert_eq!(rotation.offline_boots, vec![first_boot]);
    let (stick, second_boot) = second.identity();
    let online = ck_crypto::boot_key(&starting, &nonce, stick, second_boot).expect("online key");
    for (request, mode, key) in [
        (&requests[3], KEY_OFFLINE, &offline),
        (&requests[4], KEY_ONLINE, &online),
    ] {
        assert_eq!(request.header(KEY_HEADER), Some(mode));
        assert_eq!(request.header(SECRET_ID_HEADER), Some(ENROL_SECRET_ID));
        assert_tagged(request, key.expose());
    }
    assert_eq!(requests[3].body, event.canonical_bytes());
    assert_eq!(requests[4].path, "/api/v1/recordings");
}

#[test]
#[allow(clippy::too_many_lines)] // Exercise the HTTP and archive sides of one migration.
fn rotation_binds_overflow_boots_and_replays_a_retained_legacy_archive() {
    use ck_protocol::{
        ENROL_SECRET_ID, KEY_HEADER, KEY_OFFLINE, MAX_OFFLINE_BOOTS, SECRET_ID_HEADER,
        SESSION_PATH, SessionReply, SessionRequest,
    };

    let nonce = ck_crypto::generate_boot_nonce();
    let hub = fake_hub_replies(vec![
        (202, b"{}".to_vec()),
        (409, b"another conflict".to_vec()),
        (409, b"event 1 was already received".to_vec()),
        (
            200,
            serde_json::to_vec(&SessionReply {
                next_secret: ck_crypto::generate_stick_token(),
                next_secret_id: "new".to_owned(),
                boot_nonce: nonce.clone(),
                hub_time: time(),
            })
            .expect("session response"),
        ),
        (200, Vec::new()),
        (200, Vec::new()),
    ]);
    let dir = TempDir::new().expect("machine");
    let root = dir.path();
    machine(root, &hub.base);
    let queue = Queue::open_system(root).expect("queue");
    let mut uplink = Uplink::load(root).expect("uplink");
    let (stick, _) = uplink.identity();
    let original = queue
        .push(
            stick,
            "archived-00",
            EventKind::Login,
            json!({"handle":"test"}),
            time(),
        )
        .expect("legacy event");
    queue.archive(1).expect("legacy ingress receipt");
    for i in 1..=MAX_OFFLINE_BOOTS {
        queue
            .push(
                stick,
                &format!("archived-{i:02}"),
                EventKind::Login,
                json!({"handle":"test"}),
                time(),
            )
            .expect("legacy event");
        queue
            .archive((i + 1) as u64)
            .expect("legacy ingress receipt");
    }
    let started = std::time::Instant::now();
    assert!(matches!(
        uplink.maintain_session(Some(&queue), time(), started),
        Err(Error::SessionBacklog)
    ));
    uplink
        .maintain_session(Some(&queue), time(), started + Duration::from_secs(60))
        .expect("rotation");

    let reopened = Uplink::load(root).expect("service restart after rotation");
    let (stick, boot) = reopened.identity();
    let starting = Token::new(TOKEN);
    let online = ck_crypto::boot_key(&starting, &nonce, stick, boot).expect("online key");
    let resend = ck_crypto::sign_command_with_boot_key(
        &online,
        Command {
            id: "resend-legacy".to_owned(),
            stick_id: stick.clone(),
            issued_at: time(),
            expires_at: "2026-11-12T10:01:00Z".parse().expect("expiry"),
            action: Action::Resend {
                boot_id: "archived-00".to_owned(),
                from_seq: 1,
                to_seq: 1,
            },
        },
    );
    assert_eq!(
        reopened.process_commands(&queue, &[resend], time(), &Camera),
        1
    );
    assert!(
        root.join("var/lib/ck/queue/event-000000000001.replay")
            .is_file()
    );
    assert_eq!(
        reopened
            .flush(&queue, &reopened.events_url().expect("events"))
            .expect("replay and ack"),
        2
    );
    assert!(
        root.join("var/lib/ck/queue/event-000000000001.sent")
            .is_file()
    );

    let requests = hub.requests.lock().expect("requests");
    for (index, boot_id) in [
        (0, "archived-00"),
        (1, "archived-01"),
        (2, "archived-02"),
        (4, "archived-00"),
    ] {
        let request = &requests[index];
        assert_eq!(request.path, "/api/v1/events");
        let event: ck_protocol::Event = serde_json::from_slice(&request.body).expect("event");
        assert_eq!(event.boot_id, boot_id);
        let expected_key = ck_crypto::offline_boot_key(&starting, stick, boot_id);
        assert_eq!(request.header(KEY_HEADER), Some(KEY_OFFLINE));
        assert_eq!(request.header(SECRET_ID_HEADER), Some(ENROL_SECRET_ID));
        assert_tagged(request, expected_key.expose());
    }
    assert_eq!(requests[0].body, original.canonical_bytes());
    assert_eq!(requests[4].body, requests[0].body);
    assert_eq!(requests[3].path, SESSION_PATH);
    let rotation: SessionRequest =
        serde_json::from_slice(&requests[3].body).expect("session request");
    assert_eq!(rotation.offline_boots.len(), MAX_OFFLINE_BOOTS);
    assert!(rotation.offline_boots.contains(&original.boot_id));
    assert!(!rotation.offline_boots.iter().any(|id| id == "archived-02"));
}

#[test]
fn refused_or_invalid_sessions_keep_using_the_same_offline_credential() {
    use ck_protocol::{ENROL_SECRET_ID, SessionReply, SessionRequest};
    let bad_reply = SessionReply {
        next_secret: ck_crypto::generate_stick_token(),
        next_secret_id: "next".to_owned(),
        boot_nonce: "invalid-nonce".to_owned(),
        hub_time: time(),
    };
    let hub = fake_hub_replies(vec![
        (401, Vec::new()),
        (409, Vec::new()),
        (429, Vec::new()),
        (
            200,
            serde_json::to_vec(&bad_reply).expect("malformed success"),
        ),
    ]);
    let dir = TempDir::new().expect("machine");
    let root = dir.path();
    machine(root, &hub.base);
    let config = fs::read(root.join("etc/ck/config.json")).expect("settings");
    let mut uplink = Uplink::load(root).expect("uplink");
    let attempt = std::time::Instant::now();
    for (minute, status) in [(0, 401), (1, 409), (2, 429), (3, 200)] {
        let result =
            uplink.maintain_session(None, time(), attempt + Duration::from_secs(minute * 60));
        if status == 200 {
            assert!(matches!(result, Err(Error::SessionReply)));
        } else {
            assert!(matches!(result, Err(Error::Rejected(actual)) if actual == status));
        }
    }
    let path = ck_agent_config::boot_secret_path(
        &ck_agent_config::Root::new(root),
        &ck_crypto::sha256_hex(&config),
    );
    assert!(!path.exists());
    let requests = hub.requests.lock().expect("requests");
    for request in &*requests {
        let rotation: SessionRequest = serde_json::from_slice(&request.body).expect("rotation");
        assert_eq!(rotation.secret_id, ENROL_SECRET_ID);
    }
}

fn apply_enrolment(root: &Path) {
    let mut config: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("etc/ck/config.json")).expect("config"))
            .expect("settings");
    config["schema"] = json!(3);
    config["enrolment_code"] = json!("ABCD-EFGH-JKLM-NPQR-STUV");
    config
        .as_object_mut()
        .expect("settings object")
        .remove("token");
    fs::create_dir_all(root.join("ck-config")).expect("ckconfig folder");
    let secret = ck_crypto::ConfigSigningKey::generate();
    fs::write(
        root.join("etc/ck/config-public-keys"),
        secret.verifying_key().to_base64(),
    )
    .expect("config verification key");
    let file = root.join("ck-config/config.json");
    let config = serde_json::to_vec(&config).expect("settings JSON");
    fs::write(&file, &config).expect("enrolment settings");
    fs::write(
        file.with_extension("json.sig"),
        secret.sign(&config).to_file_text(),
    )
    .expect("signed enrolment settings");
    let root = ck_agent_config::Root::new(root);
    let settings = ck_agent_config::load(&root).expect("first boot");
    ck_agent_config::apply_basics(&root, &settings).expect("apply settings");
}

#[test]
fn an_enrolment_retry_keeps_its_proof_across_a_restart() {
    let hub = fake_hub_replies(vec![
        (307, Vec::new()),
        recording_reply(200, &json!({"stick_id":"03c9f556"})),
    ]);
    let dir = TempDir::new().expect("machine files");
    machine(dir.path(), &hub.base);
    apply_enrolment(dir.path());

    let first = Uplink::load(dir.path()).expect("load first boot");
    assert!(first.enrolment_pending().expect("pending state"));
    assert!(matches!(
        first.claim_enrolment(),
        Err(Error::EnrolmentRejected(307))
    ));

    let again = Uplink::load(dir.path()).expect("load after restart");
    assert!(again.enrolment_pending().expect("pending after restart"));
    again.claim_enrolment().expect("Hub confirms enrolment");
    let confirmed = Uplink::load(dir.path()).expect("load confirmed state");
    assert!(
        !confirmed
            .enrolment_pending()
            .expect("confirmed after restart")
    );
    confirmed.claim_enrolment().expect("no further claim");

    let requests = hub.requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.path == "/api/v1/enrol/claim")
    );
    assert!(
        requests[0].body == requests[1].body,
        "the proof changed on retry"
    );
}

const RECORDING_ID: &str = "0123456789abcdef0123456789abcdef";
const RECORDINGS: &str = "var/lib/ck/recordings";
const PENDING: &str = "var/lib/ck/recordings/upload-ready/03c9f556";

fn recording_reply(status: u16, value: &serde_json::Value) -> (u16, Vec<u8>) {
    (status, serde_json::to_vec(value).expect("reply"))
}

fn recording_status(next_chunk: u32) -> (u16, Vec<u8>) {
    recording_reply(
        200,
        &json!({
            "id": RECORDING_ID, "chunk_size": 4, "next_chunk": next_chunk, "complete": false
        }),
    )
}

fn recording_settings(root: &Path, mode: &str, end: Option<&str>, retention: Option<u32>) {
    let config = root.join("etc/ck/config.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&config).expect("read config")).expect("config");
    value["recording"]["upload"] = json!(mode);
    value["recording"]["retention_days"] = json!(retention);
    value["contest"]["end"] = json!(end);
    fs::write(config, value.to_string()).expect("config");
}

fn picture_upload_replies() -> [(u16, Vec<u8>); 3] {
    [
        recording_reply(
            200,
            &json!({"id": RECORDING_ID, "chunk_size": 4096, "next_chunk": 0, "complete": false}),
        ),
        recording_reply(200, &json!({"next_chunk": 1})),
        recording_reply(200, &json!({"complete": true})),
    ]
}

fn assert_media_upload(requests: &[Captured], file: &str, kind: &str) {
    let start = &requests[0];
    let chunk = &requests[1];
    let digest = ck_crypto::sha256_hex(&chunk.body);
    assert_eq!(start.path, "/api/v1/recordings");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&start.body).expect("start"),
        json!({"file": file, "kind": kind, "size": chunk.body.len(), "sha256": digest})
    );
    assert_eq!(
        start.header("x-ck-signature"),
        Some(ck_crypto::sign(&Token::new(TOKEN), &start.body).as_str())
    );
    assert_eq!(chunk.header("x-ck-chunk-sha256"), Some(digest.as_str()));
    assert_eq!(
        chunk.header("x-ck-signature"),
        Some(
            ck_crypto::sign(
                &Token::new(TOKEN),
                format!("ck-recording-chunk\n{RECORDING_ID}\n0\n{digest}").as_bytes(),
            )
            .as_str()
        )
    );
    assert_eq!(
        requests[2].path,
        format!("/api/v1/recordings/{RECORDING_ID}/complete")
    );
}

#[test]
#[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
fn encrypted_recordings_keep_the_hub_filename_and_sign_the_ciphertext() {
    let hub = fake_hub_replies(picture_upload_replies().into());
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "during_contest", None, None);
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    let identity = age::x25519::Identity::generate();
    let encrypted =
        age::encrypt(&identity.to_public(), b"generated recording").expect("encryption");
    let name = "screen-1.mkv.age";
    fs::write(pending.join(name), &encrypted).expect("encrypted recording");
    fs::write(pending.join(".capturing.age"), b"unfinished").expect("in-progress file");

    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("upload"),
        1
    );
    let requests = hub.requests.lock().expect("requests");
    assert_media_upload(&requests, "screen-1.mkv", "video");
    assert_eq!(requests[1].body, encrypted);
    assert_eq!(
        fs::read(root.join(RECORDINGS).join("uploaded/03c9f556").join(name)).expect("local copy"),
        encrypted
    );
    assert!(pending.join(".capturing.age").exists());
}

#[test]
#[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
fn command_screenshots_and_alert_pictures_use_the_configured_recipient() {
    struct Camera;
    impl Executor for Camera {
        fn run(&self, _: &Action) -> Result<(), String> {
            Ok(())
        }

        fn picture(&self) -> Result<Vec<u8>, String> {
            Ok(b"generated picture".to_vec())
        }
    }

    {
        let hub = fake_hub_replies(
            picture_upload_replies()
                .into_iter()
                .chain(picture_upload_replies())
                .collect(),
        );
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path();
        machine(root, &hub.base);
        let identity = age::x25519::Identity::generate();
        let path = root.join("etc/ck/config.json");
        let mut config: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("settings")).expect("settings JSON");
        config["data_recipient"] = json!(identity.to_public().to_string());
        fs::write(path, config.to_string()).expect("update settings");
        let uplink = Uplink::load(root).expect("load");
        let queue = Queue::open(root.join("var/lib/ck/queue")).expect("queue");
        let time: Timestamp = "2026-11-18T10:01:00Z".parse().expect("time");
        let signed = ck_crypto::sign_command(
            &Token::new(TOKEN),
            Command {
                id: "shot-1".to_owned(),
                stick_id: StickId::parse("03c9f556").expect("id"),
                issued_at: "2026-11-18T10:00:00Z".parse().expect("time"),
                expires_at: "2026-11-18T10:05:00Z".parse().expect("time"),
                action: Action::Screenshot,
            },
        );
        assert_eq!(uplink.process_commands(&queue, &[signed], time, &Camera), 1);
        uplink
            .network_alert(
                &queue,
                &Camera,
                ck_agent_uplink::AlertKind::Blocked,
                "example.test",
                time,
            )
            .expect("alert");
        let events = queue.pending().expect("queued events");
        let ack: CommandAck = serde_json::from_value(events[0].1.payload.clone()).expect("ack");
        assert_eq!(ack.result, AckResult::Ok);
        let alert: ck_protocol::NetworkAlert =
            serde_json::from_value(events[1].1.payload.clone()).expect("alert");
        // The Hub shows how far the picture is from the alert.
        assert!(alert.screenshot_at.is_some());
        let requests = hub.requests.lock().expect("requests");
        assert_media_upload(&requests[..3], "screenshot-shot-1.jpg", "snapshot");
        assert_media_upload(
            &requests[3..],
            &alert.screenshot.expect("alert picture"),
            "snapshot",
        );
        for request in [&requests[1], &requests[4]] {
            assert_ne!(request.body, b"generated picture");
            assert!(age::decrypt(&age::x25519::Identity::generate(), &request.body).is_err());
            assert_eq!(
                age::decrypt(&identity, &request.body).expect("decrypt picture"),
                b"generated picture"
            );
        }
        assert!(!root.join(RECORDINGS).exists());
    }
}

#[test]
fn a_screenshot_without_a_recipient_is_refused_and_nothing_reaches_the_hub() {
    let hub = fake_hub_replies(picture_upload_replies().into());
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    let uplink = Uplink::load(root).expect("load");
    assert!(matches!(
        uplink.upload_screenshot("shot-1", b"generated picture"),
        Err(RecordingError::NoRecipient)
    ));
    assert!(hub.requests.lock().expect("requests").is_empty());
    assert!(!root.join(RECORDINGS).exists());
}

#[test]
fn one_pass_uploads_many_small_pictures() {
    // More than the eight 4 MiB chunks one pass may send of videos.
    const PICTURES: usize = 30;
    let hub = fake_hub_replies(
        (0..PICTURES)
            .flat_map(|_| picture_upload_replies())
            .collect(),
    );
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "during_contest", None, None);
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    for n in 0..PICTURES {
        fs::write(pending.join(format!("snapshot-{n:02}.jpg")), b"picture").expect("picture");
    }
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("upload"),
        PICTURES
    );
}

#[test]
fn recordings_resume_with_signed_requests_after_the_hub_fails() {
    let hub = fake_hub_replies(vec![
        recording_status(0),
        recording_reply(200, &json!({"next_chunk": 1})),
        recording_reply(503, &json!({})),
        recording_status(1),
        recording_status(1),
        recording_reply(200, &json!({"next_chunk": 2})),
        recording_reply(200, &json!({"complete": true})),
    ]);
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "during_contest", None, None);
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    let video = pending.join("screen-1.mkv");
    fs::write(&video, b"abcdefg").expect("video");
    fs::write(pending.join("screen-2.mkv.tmp"), b"still recording").expect("partial");
    assert!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .is_err()
    );
    assert!(video.exists());
    assert_eq!(
        Uplink::load(root)
            .expect("reload")
            .upload_recordings()
            .expect("resume"),
        1
    );
    assert!(!video.exists());
    assert!(pending.join("screen-2.mkv.tmp").exists());
    let kept = root.join(RECORDINGS).join("uploaded/03c9f556/screen-1.mkv");
    assert_eq!(fs::read(kept).expect("local recording"), b"abcdefg");

    let requests = hub.requests.lock().expect("lock");
    assert_eq!(
        requests
            .iter()
            .map(|request| request.method.as_str())
            .collect::<Vec<_>>(),
        ["POST", "PUT", "PUT", "POST", "GET", "PUT", "POST"]
    );
    let first: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("start body");
    assert_eq!(
        first,
        json!({
            "file": "screen-1.mkv", "kind": "video", "size": 7, "sha256": ck_crypto::sha256_hex(b"abcdefg")
        })
    );
    assert_eq!(
        requests[4].path,
        format!("/api/v1/recordings/{RECORDING_ID}")
    );
    assert_eq!(requests[5].body, b"efg");

    let chunk0 = ck_crypto::sha256_hex(b"abcd");
    let chunk1 = ck_crypto::sha256_hex(b"efg");
    let signed = [
        String::from_utf8(requests[0].body.clone()).expect("start body"),
        format!("ck-recording-chunk\n{RECORDING_ID}\n0\n{chunk0}"),
        format!("ck-recording-chunk\n{RECORDING_ID}\n1\n{chunk1}"),
        String::from_utf8(requests[3].body.clone()).expect("repeated start body"),
        format!("ck-recording-status\n{RECORDING_ID}"),
        format!("ck-recording-chunk\n{RECORDING_ID}\n1\n{chunk1}"),
        format!("ck-recording-complete\n{RECORDING_ID}"),
    ];
    for (request, message) in requests.iter().zip(signed) {
        assert_eq!(request.header("x-ck-stick"), Some("03c9f556"));
        assert_eq!(
            request.header("x-ck-signature"),
            Some(ck_crypto::sign(&Token::new(TOKEN), message.as_bytes()).as_str())
        );
    }
    assert_eq!(
        requests[5].header("x-ck-chunk-sha256"),
        Some(chunk1.as_str())
    );
}

#[test]
fn a_recording_the_hub_refuses_does_not_stop_the_ones_after_it() {
    let hub = fake_hub_replies(vec![
        recording_reply(400, &json!({"error": "the picture is not a JPEG"})),
        recording_reply(
            200,
            &json!({"id": RECORDING_ID, "chunk_size": 4, "next_chunk": 2, "complete": true}),
        ),
    ]);
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "during_contest", None, None);
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    fs::write(pending.join("screen-1.mkv"), b"damaged").expect("refused");
    fs::write(pending.join("screen-2.mkv"), b"abcdefg").expect("good");
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("upload"),
        1
    );
    assert!(pending.join("screen-1.mkv").exists());
    assert!(!pending.join("screen-2.mkv").exists());
    // The next pass leaves the refused file alone: the fake Hub has no answer left for it.
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("nothing asked"),
        0
    );
}

#[test]
fn a_recording_whose_name_was_uploaded_before_is_kept_under_a_new_name() {
    let hub = fake_hub_replies(vec![recording_reply(
        200,
        &json!({"id": RECORDING_ID, "chunk_size": 4, "next_chunk": 2, "complete": true}),
    )]);
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "during_contest", None, None);
    let pending = root.join(PENDING);
    let uploaded = root.join(RECORDINGS).join("uploaded/03c9f556");
    fs::create_dir_all(&pending).expect("pending");
    fs::create_dir_all(&uploaded).expect("uploaded");
    fs::write(pending.join("screen-1.mkv"), b"abcdefg").expect("new");
    fs::write(uploaded.join("screen-1.mkv"), b"older").expect("old");
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("upload"),
        1
    );
    assert_eq!(
        fs::read(uploaded.join("screen-1.mkv")).expect("old"),
        b"older"
    );
    assert_eq!(
        fs::read(uploaded.join("screen-1-1.mkv")).expect("new"),
        b"abcdefg"
    );
    assert!(!pending.join("screen-1.mkv").exists());
}

#[test]
fn organisation_retention_overrides_the_legacy_age_without_pruning_uploads_in_waiting() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, "http://127.0.0.1:1");
    recording_settings(root, "keep", None, Some(90));
    let config = root.join("etc/ck/config.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&config).expect("config")).expect("config JSON");
    value["retention_days"] = json!(30);
    fs::write(config, value.to_string()).expect("organisation retention");
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    let expired = root.join(RECORDINGS).join("expired.mkv");
    let waiting = pending.join("waiting.mkv");
    let active = root.join(RECORDINGS).join("active.mkv.tmp");
    for path in [&expired, &waiting, &active] {
        let file = File::create(path).expect("file");
        file.set_times(
            FileTimes::new().set_modified(SystemTime::now() - Duration::from_hours(31 * 24)),
        )
        .expect("mtime");
    }
    let recent = root.join(RECORDINGS).join("recent.mkv");
    fs::write(&recent, b"recent").expect("recent");

    assert_eq!(
        Uplink::load(root)
            .expect("settings")
            .upload_recordings()
            .expect("prune"),
        0
    );
    assert!(!expired.exists());
    assert!(waiting.exists() && active.exists() && recent.exists());
}

#[test]
fn recordings_respect_opt_in_and_clean_only_expired_closed_files() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, "http://127.0.0.1:1");
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    let old_file = pending.join("old.jpg");
    let active = pending.join("capture.jpg.tmp");
    let recent = pending.join("recent.mkv");
    let local_only = root.join(RECORDINGS).join("without-upload.mkv");
    let old_time = SystemTime::now() - Duration::from_hours(72);
    for path in [&old_file, &active, &local_only] {
        let file = File::create(path).expect("file");
        file.set_times(FileTimes::new().set_modified(old_time))
            .expect("mtime");
    }
    fs::write(&recent, b"recent").expect("recent");
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("default keep"),
        0
    );
    assert!(old_file.exists() && local_only.exists());
    recording_settings(root, "after_contest", Some("2099-12-31T12:00"), Some(2));
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("before end"),
        0
    );
    // An old file the Hub has not confirmed stays; a local-only one (no upload) ages out.
    assert!(old_file.exists() && !local_only.exists());
    assert!(active.exists() && recent.exists());
    recording_settings(root, "after_contest", None, None);
    assert_eq!(
        Uplink::load(root)
            .expect("load")
            .upload_recordings()
            .expect("end required"),
        0
    );
}

#[test]
fn recordings_can_start_after_the_contest_and_never_follow_a_redirect() {
    let hub = fake_hub_replies(vec![recording_reply(307, &json!({}))]);
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    recording_settings(root, "after_contest", Some("2001-01-01T00:00"), None);
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    let clip = pending.join("snapshot-1.jpg");
    fs::write(&clip, b"abc").expect("clip");
    let result = Uplink::load(root).expect("load").upload_recordings();
    assert!(matches!(result, Err(RecordingError::Rejected(307))));
    assert!(clip.exists());
    let requests = hub.requests.lock().expect("lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/v1/recordings");
    let start: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("start");
    assert_eq!(start["kind"], "snapshot");
}

#[test]
fn the_contest_window_decides_when_recordings_upload_after_the_contest() {
    let hub = fake_hub_replies(vec![recording_reply(307, &json!({}))]);
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    let pending = root.join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    fs::write(pending.join("snapshot-1.jpg"), b"abc").expect("clip");
    let upload = |start: &str, end: &str, local_end: Option<&str>| {
        recording_settings(root, "after_contest", local_end, None);
        let config = root.join("etc/ck/config.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&config).expect("read config")).expect("config");
        value["contest_window"] = json!({"start": start, "end": end});
        fs::write(config, value.to_string()).expect("config");
        Uplink::load(root).expect("load").upload_recordings()
    };
    // A window that is still open wins over an old local end that has passed.
    let open = upload(
        "2099-01-01T08:00:00Z",
        "2099-01-01T13:00:00Z",
        Some("2001-01-01T00:00"),
    );
    assert_eq!(open.expect("contest not over"), 0);
    // Forge fills only the window, so its end alone must start the upload.
    let over = upload("2001-01-01T08:00:00Z", "2001-01-01T13:00:00Z", None);
    assert!(matches!(over, Err(RecordingError::Rejected(307))));
    assert_eq!(hub.requests.lock().expect("lock").len(), 1);
}

#[test]
fn the_heartbeat_says_what_the_stick_made_of_its_settings_file() {
    use ck_protocol::ConfigTrust;

    let hub = fake_hub(vec![]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    // A stick whose agent never kept it (an older one) says nothing.
    assert_eq!(
        uplink
            .next_heartbeat(time(), RecorderState::Recording)
            .config_trust,
        None
    );
    let marker = dir.path().join("etc/ck/config.trust");
    for (text, expected) in [
        (
            "verified
",
            Some(ConfigTrust::Verified),
        ),
        (
            "rejected 0123abcd
",
            Some(ConfigTrust::Rejected),
        ),
        (
            "unchecked
",
            Some(ConfigTrust::Unchecked),
        ),
        (
            "missing
",
            Some(ConfigTrust::Missing),
        ),
        (
            "something else
",
            None,
        ),
        ("", None),
    ] {
        fs::write(&marker, text).expect("marker");
        let sent = uplink.next_heartbeat(time(), RecorderState::Recording);
        assert_eq!(sent.config_trust, expected, "{text:?}");
    }
}

#[test]
fn sends_a_signed_heartbeat_built_from_the_machine_files() {
    let hub = fake_hub(vec![200, 200]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let url = uplink.url().expect("a server is set");
    assert!(url.ends_with("/api/v1/heartbeat"), "{url}");

    let first = uplink.next_heartbeat(time(), RecorderState::Recording);
    uplink.send(&url, &first).expect("send");
    let second = uplink.next_heartbeat(time(), RecorderState::Recording);
    uplink.send(&url, &second).expect("send again");

    let requests = hub.requests.lock().expect("lock");
    assert_eq!(requests.len(), 2);
    let request = &requests[0];
    assert_eq!(request.path, "/api/v1/heartbeat");
    assert_eq!(request.header("X-CK-Stick"), Some("03c9f556"));
    assert!(
        request
            .header("Content-Type")
            .is_some_and(|t| t.starts_with("application/json"))
    );

    // The signature is what the Hub will check with the stick's secret.
    let signature = request.header("X-CK-Signature").expect("signature");
    assert!(ck_crypto::verify(
        &Token::new(TOKEN),
        &request.body,
        signature
    ));
    assert!(!ck_crypto::verify(
        &Token::new("other"),
        &request.body,
        signature
    ));

    let sent: Heartbeat = serde_json::from_slice(&request.body).expect("a heartbeat");
    assert_eq!(sent.seq, 1);
    assert_eq!(sent.boot_id, "7f1d2c3e-0b4a-4c55-9a64-1d2e3f405162");
    assert_eq!(sent.uptime_s, 123);
    assert_eq!(sent.hostname, "team-a-1");
    assert_eq!(sent.image_version, "ck-os-base development");
    assert_eq!(sent.config_sha256, "ab".repeat(32));
    assert_eq!(
        (sent.team.as_str(), sent.site.as_str()),
        ("Team A", "Lab 1")
    );
    assert_eq!(sent.recording.mode, RecordingMode::Low);

    let again: Heartbeat = serde_json::from_slice(&requests[1].body).expect("a heartbeat");
    assert_eq!(again.seq, 2, "the sequence goes up by one");
    assert_eq!(again.boot_id, sent.boot_id);
    // The secret is only ever used to sign; it is never part of what is sent.
    for request in requests.iter() {
        assert!(!String::from_utf8_lossy(&request.body).contains(TOKEN));
    }
}

#[test]
fn advertises_unlock_only_when_the_keeper_screen_service_is_installed() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, "http://127.0.0.1:9");
    let mut uplink = Uplink::load(root).expect("load");
    let helper = root.join("usr/local/sbin/ck-screen");
    let unit = root.join("etc/systemd/system/ck-screen@.service");

    assert!(
        !uplink
            .next_heartbeat(time(), RecorderState::Off)
            .screen_unlock
    );

    fs::create_dir_all(helper.parent().expect("helper parent")).expect("helper directory");
    fs::write(helper, "").expect("helper");
    assert!(
        !uplink
            .next_heartbeat(time(), RecorderState::Off)
            .screen_unlock
    );

    fs::create_dir_all(unit.parent().expect("unit parent")).expect("unit directory");
    fs::write(unit, "").expect("unit");
    assert!(
        uplink
            .next_heartbeat(time(), RecorderState::Off)
            .screen_unlock
    );
}

#[test]
fn a_refusal_and_an_unreachable_hub_are_different_errors() {
    let hub = fake_hub(vec![401, 409, 500]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let url = uplink.url().expect("url");
    for expected in [401, 409, 500] {
        let heartbeat = uplink.next_heartbeat(time(), RecorderState::Waiting);
        assert!(matches!(
            uplink.send(&url, &heartbeat),
            Err(Error::Rejected(status)) if status == expected
        ));
    }

    // Nothing listens here any more.
    let closed = TcpListener::bind("127.0.0.1:0").expect("bind");
    let dead = format!(
        "http://{}/api/v1/heartbeat",
        closed.local_addr().expect("address")
    );
    drop(closed);
    let heartbeat = uplink.next_heartbeat(time(), RecorderState::Waiting);
    assert!(matches!(
        uplink.send(&dead, &heartbeat),
        Err(Error::Unreachable(_))
    ));
}

#[test]
fn an_unreadable_heartbeat_body_still_counts_as_a_reply() {
    let hub = fake_hub_replies(vec![(200, vec![b'x'; 1024 * 1024 + 1])]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let heartbeat = uplink.next_heartbeat(time(), RecorderState::Waiting);
    assert!(matches!(
        uplink.send(&uplink.url().expect("url"), &heartbeat),
        Err(Error::IncompleteReply(_))
    ));
}

#[test]
fn a_trailing_slash_in_the_server_address_is_not_doubled() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "https://hub.example.org/");
    let url = Uplink::load(dir.path()).expect("load").url().expect("url");
    assert_eq!(url, "https://hub.example.org/api/v1/heartbeat");
}

#[test]
fn plain_http_to_another_machine_is_not_used() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://10.0.2.2:8088/");
    let uplink = Uplink::load(dir.path()).expect("load");
    assert!(uplink.url().is_none());
    assert!(uplink.events_url().is_none());
}

#[test]
fn refused_files_are_capped_and_the_newest_are_kept() {
    let hub = fake_hub(vec![]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let folder = dir.path().join("queue");
    let queue = Queue::open(&folder).expect("open");
    for n in 2..250 {
        fs::write(folder.join(format!("event-{n:012}.refused")), "{}").expect("old file");
    }
    let event = push(&queue, &uplink, "ana");
    assert_eq!(event.seq, 1);
    let (counter, _) = queue.pending().expect("pending").remove(0);
    queue.set_aside(counter).expect("set aside");
    // The cap is applied when the queue is read next.
    queue.pending().expect("pending");
    let refused = fs::read_dir(&folder)
        .expect("read")
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "refused"))
        .count();
    assert_eq!(refused, 200);
    assert!(folder.join("event-000000000249.refused").exists());
    assert!(!folder.join("event-000000000002.refused").exists());
}

#[test]
fn an_event_the_hub_took_stays_on_the_stick_as_it_was_sent_and_old_copies_are_capped() {
    let hub = fake_hub(vec![200]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let folder = dir.path().join("queue");
    let queue = Queue::open(&folder).expect("open");
    push(&queue, &uplink, "ana");
    let (counter, _) = queue.pending().expect("pending").remove(0);
    let before = fs::read(folder.join(format!("event-{counter:012}.json"))).expect("file");

    let url = uplink.events_url().expect("url");
    assert_eq!(uplink.flush(&queue, &url).expect("flush"), 1);
    assert_eq!(queue.pending().expect("pending").len(), 0);
    let copy = folder.join(format!("event-{counter:012}.sent"));
    assert_eq!(fs::read(&copy).expect("the local copy"), before);

    // Far more copies than the cap: the oldest go, the newest stay.
    for n in 1_000_000..1_020_001_u64 {
        fs::write(folder.join(format!("event-{n:012}.sent")), "{}").expect("old copy");
    }
    queue.pending().expect("pending");
    let kept = fs::read_dir(&folder)
        .expect("read")
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "sent"))
        .count();
    assert_eq!(kept, 20_000);
    assert!(!copy.exists());
    assert!(folder.join("event-000001020000.sent").exists());
}

#[test]
fn the_recorder_state_follows_the_mode_and_the_service() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    let state = root.join("run/ck-recorder/state");
    fs::create_dir_all(state.parent().expect("parent")).expect("folder");

    assert_eq!(
        recorder_state(root, RecordingMode::Off, true),
        RecorderState::Off
    );
    assert_eq!(
        recorder_state(root, RecordingMode::Standard, false),
        RecorderState::Waiting
    );
    // An active service that says nothing, or says it waits, is not recording.
    for (written, expected) in [
        (None, RecorderState::Waiting),
        (Some("waiting"), RecorderState::Waiting),
        (Some("recording"), RecorderState::Recording),
        (Some("lowdisk"), RecorderState::LowDisk),
    ] {
        match written {
            Some(text) => fs::write(&state, format!("{text}\n")).expect("write"),
            None => drop(fs::remove_file(&state)),
        }
        assert_eq!(recorder_state(root, RecordingMode::Low, true), expected);
    }
}

fn sha(bytes: &[u8]) -> String {
    ck_crypto::sha256_hex(bytes)
}

fn push(queue: &Queue, uplink: &Uplink, user: &str) -> ck_protocol::Event {
    let (stick, boot) = uplink.identity();
    queue
        .push(
            stick,
            boot,
            EventKind::Login,
            json!({ "username": user }),
            time(),
        )
        .expect("push")
}

#[test]
fn network_reports_leave_room_in_a_filling_queue_for_logins_and_submissions() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("queue");
    let queue = Queue::open(&queue_dir).expect("open");
    // Waiting events are counted by name, so empty files stand for them.
    for n in 0..8_000 {
        File::create(queue_dir.join(format!("event-{:012}.json", 1_000_000 + n))).expect("file");
    }
    let (stick, boot) = uplink.identity();
    let add = |kind| queue.push(stick, boot, kind, json!({}), time());
    assert_eq!(add(EventKind::Login).expect("a first login").seq, 1);
    // A network report is only late, its reader sends it again: nothing is missing.
    assert!(matches!(add(EventKind::Network), Err(Error::Queue(_))));
    assert_eq!(add(EventKind::Submission).expect("it still fits").seq, 2);
    // A refused message is lost. One number is left out, however often it is tried.
    assert!(matches!(add(EventKind::Message), Err(Error::Queue(_))));
    assert!(matches!(add(EventKind::Message), Err(Error::Queue(_))));
    let next = add(EventKind::Submission).expect("a submission still fits");
    assert_eq!(next.seq, 5, "one missing report and one gap notice");
    let tail = add(EventKind::Login).expect("a login still fits");
    assert_eq!(tail.seq, 6);
    let mut uplink = uplink;
    let heartbeat = uplink.heartbeat_with_queue(time(), RecorderState::Off, Some(&queue));
    assert_eq!(heartbeat.capabilities, [ck_protocol::capability::RESEND]);
    assert_eq!(heartbeat.event_head, Some(tail.head(sha)));
    let status = heartbeat.queue.expect("reported queue");
    assert_eq!(status.pending, 5);
    assert_eq!(status.oldest_pending_seq, Some(1));
    assert_eq!(status.full_since, Some(time()));
    let gap = &queue.pending().expect("pending")[2].1;
    assert_eq!(gap.kind, EventKind::QueueGap);
    assert_eq!(
        gap.payload,
        json!({"from_seq": 3, "to_seq": 3, "cause": "full"})
    );
}

#[test]
fn a_hard_full_gap_survives_reboot_and_is_reported_when_space_returns() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("queue");
    let queue = Queue::open(&queue_dir).expect("open");
    let (stick, boot) = uplink.identity();
    let boot = boot.to_owned();
    let tail = push(&queue, &uplink, "ana");
    let recordings = dir
        .path()
        .join("var/lib/ck/recordings/upload-ready")
        .join(stick.as_str());
    fs::create_dir_all(&recordings).expect("recordings");
    fs::write(recordings.join("screen-clip.mkv"), b"closed").expect("closed clip");
    fs::write(recordings.join("screen-clip.mkv.tmp"), b"writing").expect("open clip");
    for n in 1..ck_agent_uplink::MAX_PENDING {
        File::create(queue_dir.join(format!("event-{:012}.json", 1_000_000 + n))).expect("file");
    }
    let result = queue.push(stick, &boot, EventKind::Submission, json!({}), time());
    assert!(matches!(result, Err(Error::Queue(_))));
    let heartbeat = uplink.heartbeat_with_queue(time(), RecorderState::Off, Some(&queue));
    assert_eq!(heartbeat.event_head, Some(tail.head(sha)));
    assert_eq!(
        heartbeat.queue.as_ref().expect("state").full_since,
        Some(time())
    );
    assert_eq!(heartbeat.queue.expect("state").recordings_pending, 1);

    fs::write(
        dir.path().join("proc/sys/kernel/random/boot_id"),
        "later-boot\n",
    )
    .expect("reboot");
    let mut uplink = Uplink::load(dir.path()).expect("reload");
    let queue = Queue::open(&queue_dir).expect("reopen");
    let heartbeat = uplink.heartbeat_with_queue(time(), RecorderState::Off, Some(&queue));
    assert_eq!(heartbeat.event_head, None);
    assert_eq!(heartbeat.queue.expect("state").full_since, None);
    let waiting = queue.pending().expect("waiting");
    let gap = &waiting[1].1;
    assert_eq!(
        (gap.boot_id.as_str(), gap.seq, gap.kind),
        (boot.as_str(), 3, EventKind::QueueGap)
    );
    assert_eq!(
        gap.payload,
        json!({"from_seq": 2, "to_seq": 2, "cause": "full"})
    );
}

#[test]
fn writers_adding_events_at_the_same_time_lose_none() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("queue");
    Queue::open(&queue_dir).expect("open");
    let (stick, boot) = uplink.identity();
    let (stick, boot) = (stick.clone(), boot.to_owned());

    // Capture, the uplink and `enqueue` are separate processes, each with its own `Queue`.
    let writers: Vec<_> = (0..8)
        .map(|writer| {
            let (stick, boot, queue_dir) = (stick.clone(), boot.clone(), queue_dir.clone());
            thread::spawn(move || {
                let queue = Queue::open(queue_dir).expect("open");
                for n in 0..25 {
                    queue
                        .push(
                            &stick,
                            &boot,
                            EventKind::Login,
                            json!({ "writer": writer, "n": n }),
                            time(),
                        )
                        .expect("push");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("writer");
    }

    let waiting = Queue::open(&queue_dir)
        .expect("open")
        .pending()
        .expect("pending");
    let mut seqs: Vec<u64> = waiting.iter().map(|(_, event)| event.seq).collect();
    seqs.sort_unstable();
    assert_eq!(
        seqs,
        (1..=200).collect::<Vec<u64>>(),
        "no event lost or doubled"
    );
}

#[test]
fn queued_events_form_a_chain_that_carries_on_after_a_restart_and_starts_again_each_boot() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("var/lib/ck/queue");

    let queue = Queue::open(&queue_dir).expect("open");
    push(&queue, &uplink, "ana");
    push(&queue, &uplink, "bob");
    // The agent restarts: a new Queue on the same folder carries on the same chain.
    let queue = Queue::open(&queue_dir).expect("reopen");
    push(&queue, &uplink, "cris");

    let events: Vec<_> = queue
        .pending()
        .expect("pending")
        .into_iter()
        .map(|(_, e)| e)
        .collect();
    assert_eq!(events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(events[0].prev_hash, FIRST_PREV_HASH);
    assert_eq!(verify_chain(&events, 1, FIRST_PREV_HASH, sha), Ok(()));

    // After a reboot the boot id differs and the chain starts again at 1, behind the old events.
    let (stick, _) = uplink.identity();
    let next = queue
        .push(stick, "another-boot", EventKind::Login, json!({}), time())
        .expect("push");
    assert_eq!((next.seq, next.prev_hash.as_str()), (1, FIRST_PREV_HASH));
    assert_eq!(
        queue.pending().expect("pending").len(),
        4,
        "the old boot's events wait too"
    );
    queue.archive(1).expect("old boot's first event was sent");
    let mut uplink = uplink;
    let heartbeat = uplink.heartbeat_with_queue(time(), RecorderState::Off, Some(&queue));
    let status = heartbeat.queue.expect("reported queue");
    assert_eq!(status.pending, 3);
    assert_eq!(
        status.oldest_pending_seq,
        Some(1),
        "the lowest sequence can be in a later boot"
    );
}

#[test]
fn events_are_sent_in_order_signed_and_taken_out_of_the_queue() {
    let hub = fake_hub(vec![200, 200, 200]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    for user in ["ana", "bob", "cris"] {
        push(&queue, &uplink, user);
    }

    let url = uplink.events_url().expect("url");
    assert!(url.ends_with("/api/v1/events"), "{url}");
    assert_eq!(uplink.flush(&queue, &url).expect("flush"), 3);
    assert_eq!(queue.pending().expect("pending").len(), 0);

    let requests = hub.requests.lock().expect("lock");
    let users: Vec<String> = requests
        .iter()
        .map(|r| {
            let event: ck_protocol::Event = serde_json::from_slice(&r.body).expect("an event");
            event.payload["username"].as_str().expect("user").to_owned()
        })
        .collect();
    assert_eq!(users, ["ana", "bob", "cris"]);
    for request in requests.iter() {
        assert_eq!(request.path, "/api/v1/events");
        let signature = request.header("X-CK-Signature").expect("signature");
        assert!(ck_crypto::verify(
            &Token::new(TOKEN),
            &request.body,
            signature
        ));
    }
}

#[test]
fn resend_replays_an_older_boot_with_the_original_bytes_and_signatures() {
    let hub = fake_hub(vec![202; 8]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let old = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("var/lib/ck/queue");
    let queue = Queue::open(&queue_dir).expect("queue");
    let (_, boot_id) = old.identity();
    for user in ["ana", "bob", "cris"] {
        push(&queue, &old, user);
    }
    let url = old.events_url().expect("url");
    assert_eq!(old.flush(&queue, &url).expect("initial flush"), 3);
    fs::remove_file(queue_dir.join("event-000000000002.sent")).expect("expire one event");
    let pending = push(&queue, &old, "dan");
    fs::write(
        dir.path().join("proc/sys/kernel/random/boot_id"),
        "later-boot\n",
    )
    .expect("reboot");
    let uplink = Uplink::load(dir.path()).expect("reopen");
    let (stick_id, _) = uplink.identity();
    let command = ck_crypto::sign_command(
        &Token::new(TOKEN),
        Command {
            id: "repair-1".to_owned(),
            stick_id: stick_id.clone(),
            issued_at: time(),
            expires_at: Timestamp::from(time().as_offset_date_time() + Duration::from_secs(60)),
            action: Action::Resend {
                boot_id: boot_id.to_owned(),
                from_seq: 1,
                to_seq: 4,
            },
        },
    );
    assert_eq!(
        uplink.process_commands(&queue, &[command], time(), &Camera),
        1
    );
    assert_eq!(uplink.flush(&queue, &url).expect("replay flush"), 5);
    let requests = hub.requests.lock().expect("requests");
    for (original, replay) in [(0, 3), (2, 4)] {
        assert_eq!(requests[replay].body, requests[original].body);
        assert_eq!(
            requests[replay].header("X-CK-Signature"),
            requests[original].header("X-CK-Signature")
        );
    }
    assert_eq!(requests[5].body, pending.canonical_bytes());
    let missing: ck_protocol::Event = serde_json::from_slice(&requests[6].body).expect("gap event");
    assert_eq!(missing.kind, EventKind::QueueGap);
    assert_eq!(
        missing.payload,
        json!({"boot_id": boot_id, "from_seq": 2, "to_seq": 2, "cause": "resend_missing"})
    );
}

fn resend_command(uplink: &Uplink, id: &str, from_seq: u64, to_seq: u64) -> SignedCommand {
    let (stick_id, boot_id) = uplink.identity();
    ck_crypto::sign_command(
        &Token::new(TOKEN),
        Command {
            id: id.to_owned(),
            stick_id: stick_id.clone(),
            issued_at: time(),
            expires_at: Timestamp::from(time().as_offset_date_time() + Duration::from_secs(60)),
            action: Action::Resend {
                boot_id: boot_id.to_owned(),
                from_seq,
                to_seq,
            },
        },
    )
}

#[test]
fn a_sparse_resend_queues_a_few_gaps_with_the_last_one_covering_the_rest() {
    let hub = fake_hub(vec![202; 40]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("var/lib/ck/queue");
    let queue = Queue::open(&queue_dir).expect("queue");
    for n in 0..40 {
        push(&queue, &uplink, &format!("user{n}"));
    }
    let url = uplink.events_url().expect("url");
    // One flush sends a bounded number.
    let sent =
        uplink.flush(&queue, &url).expect("flush") + uplink.flush(&queue, &url).expect("flush");
    assert_eq!(sent, 40);
    // Every other event has expired: 20 separate missing numbers.
    for counter in (1..=40).step_by(2) {
        fs::remove_file(queue_dir.join(format!("event-{counter:012}.sent"))).expect("expire");
    }
    let command = resend_command(&uplink, "repair-sparse", 1, 40);
    uplink.process_commands(&queue, &[command], time(), &Camera);
    let gaps: Vec<_> = queue
        .pending()
        .expect("pending")
        .into_iter()
        .filter(|(_, event)| event.kind == EventKind::QueueGap)
        .collect();
    assert_eq!(gaps.len(), 16);
    let last = &gaps[15].1.payload;
    assert_eq!(
        (last["from_seq"].as_u64(), last["to_seq"].as_u64()),
        (Some(31), Some(39))
    );
}

#[test]
fn a_resend_into_a_nearly_full_queue_is_refused_before_anything_moves() {
    let hub = fake_hub(vec![202]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("var/lib/ck/queue");
    let queue = Queue::open(&queue_dir).expect("queue");
    push(&queue, &uplink, "ana");
    let url = uplink.events_url().expect("url");
    assert_eq!(uplink.flush(&queue, &url).expect("flush"), 1);
    for n in 1..ck_agent_uplink::MAX_PENDING {
        File::create(queue_dir.join(format!("event-{:012}.json", 1_000_000 + n))).expect("file");
    }
    let command = resend_command(&uplink, "repair-full", 1, 3);
    uplink.process_commands(&queue, &[command], time(), &Camera);
    assert!(queue_dir.join("event-000000000001.sent").exists());
    assert!(!queue_dir.join("event-000000000001.replay").exists());
}

#[test]
fn a_resend_of_a_number_left_out_because_the_queue_was_full_reports_it_as_missing() {
    let hub = fake_hub(vec![202; 4]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("var/lib/ck/queue");
    let queue = Queue::open(&queue_dir).expect("queue");
    let (stick, boot) = uplink.identity();
    push(&queue, &uplink, "ana");
    let junk: Vec<_> = (1..ck_agent_uplink::MAX_PENDING)
        .map(|n| queue_dir.join(format!("event-{:012}.json", 1_000_000 + n)))
        .collect();
    for path in &junk {
        File::create(path).expect("file");
    }
    assert!(
        queue
            .push(stick, boot, EventKind::Submission, json!({}), time())
            .is_err()
    );
    for path in &junk {
        fs::remove_file(path).expect("space returns");
    }
    // Number 2 was left out and announced as a `full` gap, which took number 3.
    let url = uplink.events_url().expect("url");
    uplink.heartbeat_with_queue(time(), RecorderState::Off, Some(&queue));
    assert_eq!(uplink.flush(&queue, &url).expect("flush"), 2);
    let command = resend_command(&uplink, "repair-gap", 1, 3);
    uplink.process_commands(&queue, &[command], time(), &Camera);
    let payloads: Vec<_> = queue
        .pending()
        .expect("pending")
        .into_iter()
        .filter(|(_, event)| event.payload["cause"] == "resend_missing")
        .map(|(_, event)| event.payload)
        .collect();
    assert_eq!(
        payloads,
        [json!({"from_seq": 2, "to_seq": 2, "cause": "resend_missing"})]
    );
}

#[test]
fn a_failure_keeps_the_rest_in_order_and_a_later_flush_sends_them() {
    let hub = fake_hub(vec![200, 500, 200, 200]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    for user in ["ana", "bob", "cris"] {
        push(&queue, &uplink, user);
    }
    let url = uplink.events_url().expect("url");

    assert_eq!(
        uplink.flush(&queue, &url).expect("first flush"),
        1,
        "stopped at the 500"
    );
    let waiting: Vec<u64> = queue
        .pending()
        .expect("pending")
        .iter()
        .map(|(_, e)| e.seq)
        .collect();
    assert_eq!(waiting, [2, 3], "nothing lost, nothing out of order");

    assert_eq!(uplink.flush(&queue, &url).expect("second flush"), 2);
    assert_eq!(queue.pending().expect("pending").len(), 0);
}

#[test]
fn an_answer_that_redirects_is_not_the_hubs_and_the_event_stays_queued() {
    // A venue's login page answers with a redirect; the second answer would be a 200.
    let hub = fake_hub(vec![307, 200]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    push(&queue, &uplink, "ana");
    let url = uplink.events_url().expect("url");

    assert!(uplink.flush(&queue, &url).is_err());
    assert_eq!(queue.pending().expect("pending").len(), 1, "not lost");
    assert_eq!(
        hub.requests.lock().expect("lock").len(),
        1,
        "the redirect was not followed"
    );
}

#[test]
fn one_flush_sends_a_bounded_number_of_events() {
    let hub = fake_hub(vec![200; 26]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    for n in 0..26 {
        push(&queue, &uplink, &format!("user{n}"));
    }
    let url = uplink.events_url().expect("url");
    // A quarter of a minute's share at the 15 s interval, under the Hub's limit with heartbeats.
    assert_eq!(uplink.flush(&queue, &url).expect("flush"), 25);
    assert_eq!(queue.pending().expect("pending").len(), 1, "the rest waits");
}

#[test]
fn the_status_page_is_read_without_the_sticks_name_or_signature() {
    let page = br#"{"hub":"down","hours":[]}"#.to_vec();
    let hub = fake_hub_replies(vec![(200, page), (404, Vec::new())]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    assert_eq!(uplink.hub_up_by_status_page(), Some(false));
    assert_eq!(uplink.hub_up_by_status_page(), None, "no proxy serves it");
    let requests = hub.requests.lock().expect("lock");
    assert_eq!(requests[0].path, "/status.json");
    assert_eq!(requests[0].header("x-ck-stick"), None);
    assert_eq!(requests[0].header("x-ck-signature"), None);
}

#[test]
fn the_status_page_with_added_fields_is_still_read() {
    // Extra top-level keys the Hub now adds (shapes abridged); only "hub" is read.
    let page = br#"{"hub":"up","hours":[{"hour":"2026-12-10T10:00:00Z","state":"ok"}],"components":{"downloads":"ok"},"days":[{"day":"2026-12-10","state":"ok"}],"incidents":[{"title":"x","components":["downloads"]}]}"#.to_vec();
    let hub = fake_hub_replies(vec![(200, page)]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    assert_eq!(uplink.hub_up_by_status_page(), Some(true));
}

#[test]
fn a_stick_that_gets_nothing_through_waits_longer_but_not_for_ever() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "https://hub.example.org");
    let uplink = Uplink::load(dir.path()).expect("load");
    let seconds = Duration::from_secs;
    assert_eq!(uplink.wait_after(0), seconds(15));
    assert!((seconds(30)..=seconds(45)).contains(&uplink.wait_after(1)));
    for failures in [2, 7, u32::MAX] {
        assert!((seconds(60)..=seconds(90)).contains(&uplink.wait_after(failures)));
    }
}

#[test]
fn only_the_matching_duplicate_conflict_archives_an_event() {
    let hub = fake_hub_replies(vec![
        (409, b"rotated".to_vec()),
        (409, b"event 2 was already received".to_vec()),
        (409, b"event 1 was already received".to_vec()),
    ]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    push(&queue, &uplink, "ana");
    let url = uplink.events_url().expect("url");
    for _ in 0..2 {
        assert!(matches!(
            uplink.flush(&queue, &url),
            Err(Error::Rejected(409))
        ));
        assert_eq!(queue.pending().expect("pending").len(), 1);
    }
    assert_eq!(uplink.flush(&queue, &url).expect("genuine duplicate"), 1);
    assert_eq!(queue.pending().expect("pending").len(), 0);

    push(&queue, &uplink, "bob");
    let closed = TcpListener::bind("127.0.0.1:0").expect("bind");
    let dead = format!(
        "http://{}/api/v1/events",
        closed.local_addr().expect("address")
    );
    drop(closed);
    assert!(matches!(
        uplink.flush(&queue, &dead),
        Err(Error::Unreachable(_))
    ));
    assert_eq!(queue.pending().expect("pending").len(), 1);
}

#[test]
fn a_damaged_file_is_set_aside_and_a_huge_payload_is_refused() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("queue");
    let queue = Queue::open(&queue_dir).expect("open");
    push(&queue, &uplink, "ana");
    fs::write(queue_dir.join("event-000000000009.json"), "{ not an event").expect("damage");
    push(&queue, &uplink, "bob");

    let events = queue.pending().expect("pending");
    assert_eq!(
        events.len(),
        2,
        "the damaged file does not block the others"
    );
    assert!(queue_dir.join("event-000000000009.bad").exists());

    let (stick, boot) = uplink.identity();
    let huge = json!({ "text": "x".repeat(20_000) });
    let refused = queue.push(stick, boot, EventKind::Login, huge, time());
    assert!(matches!(refused, Err(Error::Queue(_))), "{refused:?}");
    assert_eq!(queue.pending().expect("pending").len(), 2);
}

#[test]
fn a_restart_in_the_same_boot_carries_on_the_heartbeat_sequence_and_a_new_boot_starts_at_1() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let mut first = Uplink::load(dir.path()).expect("load");
    assert_eq!(
        first.next_heartbeat(time(), RecorderState::Recording).seq,
        1
    );
    assert_eq!(
        first.next_heartbeat(time(), RecorderState::Recording).seq,
        2
    );

    // The service restarts: a new Uplink in the same boot goes on from 3, so the Hub keeps
    // accepting heartbeats.
    let mut restarted = Uplink::load(dir.path()).expect("reload");
    assert_eq!(
        restarted
            .next_heartbeat(time(), RecorderState::Recording)
            .seq,
        3
    );

    // A reboot gives a new boot id, and the sequence starts again at 1.
    fs::write(
        dir.path().join("proc/sys/kernel/random/boot_id"),
        "a-different-boot
",
    )
    .expect("new boot");
    let mut rebooted = Uplink::load(dir.path()).expect("after reboot");
    assert_eq!(
        rebooted
            .next_heartbeat(time(), RecorderState::Recording)
            .seq,
        1
    );
}

#[test]
fn an_event_the_hub_refuses_for_good_is_set_aside_and_the_next_one_is_sent() {
    let hub = fake_hub(vec![400, 200]);
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &hub.base);
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    push(&queue, &uplink, "ana");
    push(&queue, &uplink, "bob");
    let url = uplink.events_url().expect("url");

    assert_eq!(uplink.flush(&queue, &url).expect("flush"), 1);
    assert_eq!(queue.pending().expect("pending").len(), 0);
    let refused = fs::read_dir(dir.path().join("queue"))
        .expect("queue")
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "refused"))
        .count();
    assert_eq!(refused, 1, "kept for the organizer, out of the way");
}

#[test]
fn a_crash_between_the_state_and_the_event_leaves_a_gap_not_a_reused_number() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:1");
    let uplink = Uplink::load(dir.path()).expect("load");
    let queue_dir = dir.path().join("queue");
    let queue = Queue::open(&queue_dir).expect("open");
    push(&queue, &uplink, "ana");
    // The crash: the state moved on to event 2 but its file was never written.
    let state = fs::read_to_string(queue_dir.join("state.json")).expect("state");
    let moved = state.replace("\"counter\":1", "\"counter\":2");
    assert_ne!(state, moved, "the state names the counter");
    fs::write(queue_dir.join("state.json"), moved).expect("write");

    let next = push(&queue, &uplink, "bob");
    let files: Vec<u64> = queue
        .pending()
        .expect("pending")
        .iter()
        .map(|(counter, _)| *counter)
        .collect();
    assert_eq!(files, [1, 3], "the first event is not overwritten");
    assert_eq!(next.seq, 2);
}

#[test]
fn heartbeats_events_and_recordings_refuse_plain_http_to_another_machine() {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://10.0.2.2:8088/");
    recording_settings(dir.path(), "during_contest", None, None);
    let pending = dir.path().join(PENDING);
    fs::create_dir_all(&pending).expect("pending");
    fs::write(pending.join("screen-1.mkv"), b"abcdefg").expect("video");
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let heartbeat = uplink.next_heartbeat(time(), RecorderState::Waiting);
    assert!(matches!(
        uplink.send("http://10.0.2.2:8088/api/v1/heartbeat", &heartbeat),
        Err(Error::InsecureAddress)
    ));
    let queue = Queue::open(dir.path().join("queue")).expect("open");
    push(&queue, &uplink, "ana");
    assert!(matches!(
        uplink.flush(&queue, "http://10.0.2.2:8088/api/v1/events"),
        Err(Error::InsecureAddress)
    ));
    assert_eq!(queue.pending().expect("pending").len(), 1);
    assert_eq!(uplink.upload_recordings().expect("no upload"), 0);
    assert!(pending.join("screen-1.mkv").exists());
}

/// Takes the same picture every time.
struct Camera;

impl Executor for Camera {
    fn run(&self, _: &Action) -> Result<(), String> {
        Err("only pictures here".to_owned())
    }

    fn picture(&self) -> Result<Vec<u8>, String> {
        Ok(b"jpeg".to_vec())
    }
}

#[test]
#[allow(deprecated)] // The settings contract uses the classic age X25519 recipient.
fn a_screenshot_is_uploaded_at_once_and_is_done_only_when_the_hub_has_it() {
    let mut replies = picture_upload_replies().to_vec();
    replies.push(recording_reply(404, &json!({})));
    let hub = fake_hub_replies(replies);
    let dir = TempDir::new().expect("machine files");
    machine(dir.path(), &hub.base);
    // The default upload setting keeps recordings on the stick; a screenshot goes anyway.
    recording_settings(dir.path(), "keep", None, None);
    let path = dir.path().join("etc/ck/config.json");
    let mut config: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("settings")).expect("settings JSON");
    let identity = age::x25519::Identity::generate();
    config["data_recipient"] = json!(identity.to_public().to_string());
    fs::write(path, config.to_string()).expect("update settings");
    let queue = Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
    let commands: Vec<SignedCommand> = ["shot-1", "shot-2"]
        .map(|id| {
            ck_crypto::sign_command(
                &Token::new(TOKEN),
                Command {
                    id: id.to_owned(),
                    stick_id: StickId::parse("03c9f556").expect("id"),
                    issued_at: time(),
                    expires_at: "2026-11-12T10:05:00Z".parse().expect("time"),
                    action: Action::Screenshot,
                },
            )
        })
        .into();

    let uplink = Uplink::load(dir.path()).expect("load");
    assert_eq!(
        uplink.process_commands(&queue, &commands, time(), &Camera),
        1
    );
    // Only one picture a reply; the Hub sends the other again with the next one.
    assert_eq!(queue.pending().expect("pending").len(), 1);
    assert_eq!(
        uplink.process_commands(&queue, &commands[1..], time(), &Camera),
        0
    );

    let results: Vec<AckResult> = queue
        .pending()
        .expect("pending")
        .into_iter()
        .map(|(_, event)| {
            serde_json::from_value::<CommandAck>(event.payload)
                .expect("an ack")
                .result
        })
        .collect();
    assert_eq!(results, [AckResult::Ok, AckResult::Failed]);
    let requests = hub.requests.lock().expect("requests");
    let start: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("start");
    assert_eq!(start["file"], "screenshot-shot-1.jpg");
    assert_eq!(start["kind"], "snapshot");
    assert_eq!(
        age::decrypt(&identity, &requests[1].body).expect("decrypt"),
        b"jpeg"
    );
    assert!(requests[2].path.ends_with("/complete"));
}

#[test]
fn active_evidence_log_uploads_periodically_without_touching_active_file_and_handles_conflict() {
    let mut replies: Vec<(u16, Vec<u8>)> = Vec::new();
    // First snapshot upload (3 requests: start, chunk, complete).
    replies.extend(picture_upload_replies());
    // Second snapshot upload after appending (3 requests).
    replies.extend(picture_upload_replies());
    // Third snapshot upload rejected by an older Hub with 409 Conflict.
    replies.push(recording_reply(
        409,
        &json!({"error": "this file name was already used for other content"}),
    ));
    let hub = fake_hub_replies(replies);
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    machine(root, &hub.base);
    let boot = "7f1d2c3e-0b4a-4c55-9a64-1d2e3f405162";
    let evidence_dir = root.join("var/lib/ck/evidence");
    fs::create_dir_all(&evidence_dir).expect("evidence dir");
    let active = evidence_dir.join(format!("{boot}.log"));
    let partial = evidence_dir.join(format!(".{boot}.log.partial"));
    let snap = evidence_dir.join(format!(".{boot}.log.snap"));
    let sent_marker = evidence_dir.join(format!("{boot}.log.sent"));
    let refused = evidence_dir.join(format!(".{boot}.log.refused"));

    // Write one complete line plus a simulated torn trailing line.
    let initial = b"line-one-cipher\ntorn-tail";
    fs::write(&active, initial).expect("write active");

    let uplink = Uplink::load(root).expect("load");
    assert_eq!(uplink.upload_evidence().expect("first upload"), 1);
    assert!(!sent_marker.exists(), "active log must not be marked .sent");
    assert!(!snap.exists(), "temporary snapshot must be removed");
    assert!(partial.exists(), "partial marker tracks last snapshot");
    assert_eq!(
        fs::read(&active).expect("active intact"),
        initial,
        "active log must not be truncated or deleted"
    );
    {
        let requests = hub.requests.lock().expect("requests");
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].body, b"line-one-cipher\n");
    }

    // Within 15 minutes, a second call is skipped even if the log grew.
    fs::write(&active, b"line-one-cipher\nline-two-cipher\n").expect("grow");
    assert_eq!(uplink.upload_evidence().expect("throttled"), 0);
    assert_eq!(hub.requests.lock().expect("requests").len(), 3);

    // Backdate the partial marker past 15 minutes: still skipped when content matches last upload.
    let old = SystemTime::now() - Duration::from_mins(20);
    fs::write(&active, b"line-one-cipher\n").expect("same");
    File::options()
        .write(true)
        .open(&partial)
        .and_then(|f| f.set_modified(old))
        .expect("backdate");
    assert_eq!(uplink.upload_evidence().expect("unchanged"), 0);
    assert_eq!(hub.requests.lock().expect("requests").len(), 3);

    // Append a new complete line: now uploaded!
    fs::write(&active, b"line-one-cipher\nline-two-cipher\n").expect("append");
    assert_eq!(uplink.upload_evidence().expect("second upload"), 1);
    {
        let requests = hub.requests.lock().expect("requests");
        assert_eq!(requests.len(), 6);
        assert_eq!(requests[4].body, b"line-one-cipher\nline-two-cipher\n");
    }

    // Simulate an older Hub returning 409 Conflict: does not error or delete active log, and backs off.
    let third = b"line-one-cipher\nline-two-cipher\nline-three-cipher\n";
    fs::write(&active, third).expect("append third");
    File::options()
        .write(true)
        .open(&partial)
        .and_then(|f| f.set_modified(old))
        .expect("backdate");
    assert_eq!(uplink.upload_evidence().expect("conflict handled"), 0);
    assert!(refused.exists(), "refusal backoff marker created");
    assert_eq!(fs::read(&active).expect("still intact"), third);
    assert_eq!(hub.requests.lock().expect("requests").len(), 7);
    // Subsequent call within refusal window is skipped without hitting the Hub again.
    assert_eq!(uplink.upload_evidence().expect("backed off"), 0);
    assert_eq!(hub.requests.lock().expect("requests").len(), 7);
}

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Mutex;
use std::thread;

use ck_agent_uplink::{AlertKind, Executor, Queue, RecordingError, Uplink, alert_screenshot_id};
use ck_protocol::{
    AckResult, Action, Command, CommandAck, EventKind, HeartbeatReply, IdentityRequired,
    RecorderState, Refusal, SignedCommand, StickId, Timestamp, Token,
};
use tempfile::TempDir;

const TOKEN: &str = "the-stick-secret";

fn at(text: &str) -> Timestamp {
    text.parse().expect("time")
}

/// The stick's clock in every test.
fn now() -> Timestamp {
    at("2026-11-18T10:01:00Z")
}

fn machine(root: &Path, url: &str) {
    let files = [
        (
            "etc/ck/config.json",
            format!(
                r#"{{"schema":2,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"{TOKEN}",
                    "team":"Team A","site":"Lab 1","recording":{{"mode":"low"}},
                    "api":{{"url":"{url}","heartbeat_s":15}}}}"#
            ),
        ),
        ("proc/sys/kernel/random/boot_id", "boot-1\n".to_owned()),
    ];
    for (path, content) in files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        fs::write(file, content).expect(path);
    }
}

/// Remembers what it was asked to do and can be told to fail.
#[derive(Default)]
struct FakeExecutor {
    ran: Mutex<Vec<Action>>,
    fail: bool,
}

impl Executor for FakeExecutor {
    fn run(&self, action: &Action) -> Result<(), String> {
        self.ran.lock().expect("lock").push(action.clone());
        if self.fail {
            Err("it did not work".to_owned())
        } else {
            Ok(())
        }
    }
}

impl FakeExecutor {
    fn actions(&self) -> Vec<Action> {
        self.ran.lock().expect("lock").clone()
    }
}

fn command(id: &str, action: Action) -> Command {
    Command {
        id: id.to_owned(),
        stick_id: StickId::parse("03c9f556").expect("id"),
        issued_at: at("2026-11-18T10:00:00Z"),
        expires_at: at("2026-11-18T10:05:00Z"),
        action,
    }
}

fn signed(command: Command) -> SignedCommand {
    ck_crypto::sign_command(&Token::new(TOKEN), command)
}

/// The acknowledgements waiting in the queue, oldest first.
fn acks(queue: &Queue) -> Vec<CommandAck> {
    queue
        .pending()
        .expect("pending")
        .into_iter()
        .filter(|(_, event)| event.kind == EventKind::CommandAck)
        .map(|(_, event)| serde_json::from_value(event.payload).expect("an ack"))
        .collect()
}

struct Stick {
    dir: TempDir,
    queue: Queue,
}

fn stick() -> Stick {
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), "http://127.0.0.1:9");
    let queue = Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
    Stick { dir, queue }
}

impl Stick {
    fn uplink(&self) -> Uplink {
        Uplink::load(self.dir.path()).expect("load")
    }
}

#[test]
fn a_valid_command_runs_once_and_is_acknowledged() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let lock = signed(command("c-1", Action::LockScreen));

    let ran = stick
        .uplink()
        .process_commands(&stick.queue, &[lock], now(), &executor);
    assert_eq!(ran, 1);
    assert_eq!(executor.actions(), [Action::LockScreen]);
    assert_eq!(
        acks(&stick.queue),
        [CommandAck {
            command_id: "c-1".to_owned(),
            result: AckResult::Ok,
            refusal: None
        }]
    );
}

#[test]
fn only_a_newer_signed_contest_window_survives_reload_until_settings_change() {
    let stick = stick();
    let window = ck_protocol::ContestWindow {
        start: at("2026-11-18T10:00:00Z"),
        end: at("2026-11-18T15:00:00Z"),
    };
    let action = |end| Action::SetContestWindow {
        start: window.start,
        end,
    };
    let forged = ck_crypto::sign_command(
        &Token::new("not-the-secret"),
        command("window-forged", action(window.end)),
    );
    let reversed = signed(command("window-reversed", action(window.start)));
    let mut newest = command("window-current", action(window.end));
    newest.issued_at = now();
    let older = signed(command("window-older", action(at("2026-11-18T12:00:00Z"))));
    let uplink = stick.uplink();
    let executor = FakeExecutor::default();
    assert_eq!(
        uplink.process_commands(&stick.queue, &[forged, reversed], now(), &executor),
        0
    );
    assert_eq!(stick.uplink().contest_window(), None);
    assert_eq!(
        uplink.process_commands(&stick.queue, &[signed(newest)], now(), &executor),
        1
    );
    uplink.process_commands(&stick.queue, &[older], now(), &executor);
    assert_eq!(stick.uplink().contest_window(), Some(window));
    assert_eq!(
        stick
            .uplink()
            .next_heartbeat(now(), RecorderState::Off)
            .contest_window_sha256,
        Some(window.sha256())
    );
    machine(stick.dir.path(), "http://127.0.0.1:10");
    assert_eq!(stick.uplink().contest_window(), None);
}

#[test]
fn a_forged_or_malformed_resend_leaves_the_archive_alone() {
    let stick = stick();
    let uplink = stick.uplink();
    let (stick_id, boot_id) = uplink.identity();
    stick
        .queue
        .push(
            stick_id,
            boot_id,
            EventKind::Login,
            serde_json::json!({}),
            now(),
        )
        .expect("event");
    stick.queue.archive(1).expect("archive");
    let action = |from_seq| Action::Resend {
        boot_id: boot_id.to_owned(),
        from_seq,
        to_seq: 1,
    };
    let forged = ck_crypto::sign_command(
        &Token::new("other-key"),
        command("resend-forged", action(1)),
    );
    let malformed = signed(command("resend-bad-range", action(0)));
    let executor = FakeExecutor::default();
    assert_eq!(
        uplink.process_commands(&stick.queue, &[forged, malformed], now(), &executor),
        0
    );
    let waiting = stick.queue.pending().expect("pending");
    assert_eq!(waiting.len(), 2);
    assert!(
        waiting
            .iter()
            .all(|(_, event)| event.kind == EventKind::CommandAck)
    );
    assert_eq!(acks(&stick.queue)[1].refusal, Some(Refusal::Malformed));
    assert_eq!(executor.actions(), []);
}

#[test]
fn a_replayed_command_is_refused_even_after_a_reboot() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let message = signed(command(
        "c-2",
        Action::Message {
            text: "Contest ends in 10 minutes".to_owned(),
        },
    ));

    stick.uplink().process_commands(
        &stick.queue,
        std::slice::from_ref(&message),
        now(),
        &executor,
    );
    // A fresh Uplink stands for the agent after a reboot: the list of run ids is on disk.
    let ran = stick
        .uplink()
        .process_commands(&stick.queue, &[message], now(), &executor);

    assert_eq!(ran, 0);
    assert_eq!(executor.actions().len(), 1, "it ran only the first time");
    let acks = acks(&stick.queue);
    assert_eq!(acks[1].result, AckResult::Refused);
    assert_eq!(acks[1].refusal, Some(Refusal::Replayed));
}

#[test]
fn refuses_what_is_expired_forged_changed_or_for_another_stick() {
    let stick = stick();
    let executor = FakeExecutor::default();

    let mut expired = command("c-3", Action::Shutdown);
    expired.expires_at = at("2026-11-18T10:00:30Z");
    let forged = ck_crypto::sign_command(
        &Token::new("not-the-secret"),
        command("c-4", Action::Shutdown),
    );
    let mut changed = signed(command("c-5", Action::LockScreen));
    changed.command.action = Action::Shutdown;
    let mut elsewhere = command("c-6", Action::Shutdown);
    elsewhere.stick_id = StickId::parse("another").expect("id");

    let commands = [signed(expired), forged, changed, signed(elsewhere)];
    let ran = stick
        .uplink()
        .process_commands(&stick.queue, &commands, now(), &executor);

    assert_eq!(ran, 0);
    assert_eq!(executor.actions(), [], "nothing ran");
    let reasons: Vec<Option<Refusal>> = acks(&stick.queue).iter().map(|a| a.refusal).collect();
    assert_eq!(
        reasons,
        [
            Some(Refusal::Expired),
            Some(Refusal::BadSignature),
            Some(Refusal::BadSignature),
            Some(Refusal::WrongStick)
        ]
    );
}

#[test]
fn a_command_that_fails_is_acknowledged_as_failed_and_not_run_again() {
    let stick = stick();
    let executor = FakeExecutor {
        fail: true,
        ..FakeExecutor::default()
    };
    let lock = signed(command("c-7", Action::LockScreen));

    let uplink = stick.uplink();
    uplink.process_commands(&stick.queue, std::slice::from_ref(&lock), now(), &executor);
    uplink.process_commands(&stick.queue, &[lock], now(), &executor);

    assert_eq!(executor.actions().len(), 1);
    let acks = acks(&stick.queue);
    assert_eq!(acks[0].result, AckResult::Failed);
    assert_eq!(acks[1].refusal, Some(Refusal::Replayed));
}

#[test]
fn the_ack_never_holds_the_text_of_a_message() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let message = signed(command(
        "c-8",
        Action::Message {
            text: "secret announcement".to_owned(),
        },
    ));
    stick
        .uplink()
        .process_commands(&stick.queue, &[message], now(), &executor);

    for (_, event) in stick.queue.pending().expect("pending") {
        assert!(!event.payload.to_string().contains("announcement"));
    }
}

/// A Hub that answers one request with `body`.
fn hub_answering(body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let body = body.to_owned();
    thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buffer = [0_u8; 8192];
        let mut data = Vec::new();
        let header_end = loop {
            let read = stream.read(&mut buffer).expect("read");
            data.extend_from_slice(&buffer[..read]);
            if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
            assert!(read > 0, "the request ended early");
        };
        // Read the whole request, or closing the connection with unread data resets it.
        let head = String::from_utf8_lossy(&data[..header_end]).to_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        while data.len() < header_end + length {
            let read = stream.read(&mut buffer).expect("read body");
            data.extend_from_slice(&buffer[..read]);
        }
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).expect("reply");
    });
    base
}

fn heartbeat_to(url: &str, dir: &TempDir) -> HeartbeatReply {
    machine(dir.path(), url);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let heartbeat = uplink.next_heartbeat(now(), RecorderState::Off);
    let target = uplink.url().expect("url");
    uplink.send_heartbeat(&target, &heartbeat).expect("sent")
}

#[test]
fn the_heartbeat_reply_carries_the_commands() {
    let sent = signed(command("c-9", Action::Shutdown));
    let body = serde_json::to_string(&HeartbeatReply {
        commands: vec![sent.clone()],
        hub_time: Some("2026-12-08T10:00:00Z".parse().expect("time")),
    })
    .expect("json");
    let dir = TempDir::new().expect("temp dir");
    let reply = heartbeat_to(&hub_answering(&body), &dir);
    assert_eq!(reply.commands, [sent]);
    assert_eq!(
        reply.hub_time,
        Some("2026-12-08T10:00:00Z".parse().expect("time"))
    );
}

#[test]
fn an_empty_or_unknown_answer_means_no_commands() {
    for body in ["", "{}", "OK", r#"{"commands":[],"something":"new"}"#] {
        let dir = TempDir::new().expect("temp dir");
        let reply = heartbeat_to(&hub_answering(body), &dir);
        assert_eq!(reply.commands, [], "answer {body:?}");
    }
}

#[test]
fn only_a_few_commands_of_one_reply_run() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let many: Vec<_> = (0..25)
        .map(|n| signed(command(&format!("many-{n}"), Action::LockScreen)))
        .collect();
    let ran = stick
        .uplink()
        .process_commands(&stick.queue, &many, now(), &executor);
    assert_eq!(ran, 10);
}

#[test]
fn a_command_with_an_unknown_action_does_not_drop_the_others() {
    let known = signed(command("c-lock", Action::LockScreen));
    let unknown = serde_json::json!({
        "command": {
            "id": "c-new", "stick_id": "03c9f556",
            "issued_at": "2026-11-18T10:00:00Z", "expires_at": "2026-11-18T10:30:00Z",
            "action": { "type": "reboot_to_firmware" }
        },
        "signature": "00"
    });
    let body = serde_json::json!({ "commands": [unknown, known] }).to_string();
    let dir = TempDir::new().expect("temp dir");
    let reply = heartbeat_to(&hub_answering(&body), &dir);
    assert_eq!(reply.commands, [known]);
}

/// Counts the pictures it is asked for. None is ever made, so nothing is uploaded.
#[derive(Default)]
struct Camera(Mutex<usize>);

impl Executor for Camera {
    fn run(&self, _: &Action) -> Result<(), String> {
        Ok(())
    }

    fn picture(&self) -> Result<Vec<u8>, String> {
        *self.0.lock().expect("lock") += 1;
        Err("no screen".to_owned())
    }
}

#[test]
fn a_replayed_screenshot_does_not_hold_back_the_next_one() {
    let stick = stick();
    let camera = Camera::default();
    let shots = [
        signed(command("shot-1", Action::Screenshot)),
        signed(command("shot-2", Action::Screenshot)),
    ];
    let uplink = stick.uplink();
    uplink.process_commands(&stick.queue, &shots, now(), &camera);
    assert_eq!(*camera.0.lock().expect("lock"), 1, "one picture a reply");
    // The Hub has not seen the first answer yet and sends both again.
    uplink.process_commands(&stick.queue, &shots, now(), &camera);
    assert_eq!(*camera.0.lock().expect("lock"), 2);
    let last = acks(&stick.queue).pop().expect("an ack");
    assert_eq!(last.command_id, "shot-2");
}

/// Takes a moment for every command, as an upload does.
struct Slow;

impl Executor for Slow {
    fn run(&self, _: &Action) -> Result<(), String> {
        thread::sleep(std::time::Duration::from_millis(50));
        Ok(())
    }
}

#[test]
fn a_command_that_expires_while_the_one_before_runs_is_not_run() {
    let stick = stick();
    let mut late = command("c-late", Action::Shutdown);
    late.expires_at = at("2026-11-18T10:01:00.010Z");
    let commands = [signed(command("c-first", Action::LockScreen)), signed(late)];
    let ran = stick
        .uplink()
        .process_commands(&stick.queue, &commands, now(), &Slow);
    assert_eq!(ran, 1);
    assert_eq!(acks(&stick.queue)[1].refusal, Some(Refusal::Expired));
}

/// Handled by the agent itself, not by the machine executor, and kept for the next boot.
#[test]
fn the_identity_mode_is_kept_and_reported_in_the_heartbeat() {
    let stick = stick();
    let mut uplink = stick.uplink();
    let mode = |uplink: &mut Uplink| {
        uplink
            .next_heartbeat(now(), RecorderState::Off)
            .identity_required
    };
    assert_eq!(mode(&mut uplink), Some(IdentityRequired::None));
    let set = signed(command(
        "c-identity",
        Action::SetIdentityRequired {
            mode: IdentityRequired::Name,
        },
    ));
    let executor = FakeExecutor::default();
    assert_eq!(
        uplink.process_commands(&stick.queue, &[set], now(), &executor),
        1
    );
    assert_eq!(executor.actions(), []);
    assert_eq!(mode(&mut uplink), Some(IdentityRequired::Name));
}

#[test]
fn a_site_list_is_applied_and_the_heartbeat_reports_its_hash() {
    struct Proxy;
    impl Executor for Proxy {
        fn run(&self, action: &Action) -> Result<(), String> {
            panic!("not a machine command: {action:?}")
        }
        fn reload_proxy(&self) -> Result<(), String> {
            Ok(())
        }
    }

    let stick = stick();
    let mut uplink = stick.uplink();
    let hash = |uplink: &mut Uplink| {
        uplink
            .next_heartbeat(now(), RecorderState::Off)
            .allowed_sites_sha256
    };
    // Sent from the start: it is how the Hub learns that this stick takes the command.
    assert_eq!(
        hash(&mut uplink),
        Some(ck_protocol::allowed_sites_sha256(&[]))
    );

    let sites = vec!["example.org".to_owned()];
    let set = signed(command(
        "c-sites",
        Action::SetAllowedSites {
            sites: sites.clone(),
        },
    ));
    assert_eq!(
        uplink.process_commands(&stick.queue, &[set], now(), &Proxy),
        1
    );
    assert_eq!(
        hash(&mut uplink),
        Some(ck_protocol::allowed_sites_sha256(&sites))
    );

    // A machine whose proxy cannot take the list says it failed and keeps reporting the old one.
    let other = signed(command(
        "c-other",
        Action::SetAllowedSites { sites: Vec::new() },
    ));
    uplink.process_commands(&stick.queue, &[other], now(), &FakeExecutor::default());
    assert_eq!(acks(&stick.queue)[1].result, AckResult::Failed);
    assert_eq!(
        hash(&mut uplink),
        Some(ck_protocol::allowed_sites_sha256(&sites))
    );

    let replaced = |uplink: &mut Uplink| {
        let beat = uplink.next_heartbeat(now(), RecorderState::Off);
        beat.firewall.expect("a stick with a proxy")
    };
    let only = vec!["only.example.org".to_owned()];
    let replace = signed(command(
        "c-replace",
        Action::ReplaceAllowedSites {
            sites: only.clone(),
        },
    ));
    uplink.process_commands(&stick.queue, &[replace], now(), &Proxy);
    assert_eq!(replaced(&mut uplink).allowed, Some(only.clone()));
    assert_eq!(
        replaced(&mut uplink).replaced_sha256,
        Some(ck_protocol::allowed_sites_sha256(&only))
    );
    let reset = signed(command("c-reset", Action::ResetAllowedSites));
    uplink.process_commands(&stick.queue, &[reset], now(), &Proxy);
    assert_eq!(replaced(&mut uplink).replaced_sha256, None);
    assert_eq!(replaced(&mut uplink).allowed, Some(sites));
}

#[test]
fn a_reply_with_two_full_site_lists_is_read() {
    let sites: Vec<String> = (0..200)
        .map(|n| format!("{}{n:03}.{0}.{0}.{}.org", "a".repeat(60), "b".repeat(50)))
        .collect();
    let list = |id| {
        signed(command(
            id,
            Action::SetAllowedSites {
                sites: sites.clone(),
            },
        ))
    };
    let reply = HeartbeatReply {
        commands: vec![list("c-old"), list("c-new")],
        hub_time: None,
    };
    let body = serde_json::to_string(&reply).expect("json");
    assert!(body.len() > 90_000, "{}", body.len());

    let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a request");
        // The whole request first: closing with bytes unread would reset the connection.
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut length = 0;
        let mut line = String::new();
        while reader.read_line(&mut line).expect("a header") > 2 {
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().expect("a length");
            }
            line.clear();
        }
        reader.read_exact(&mut vec![0; length]).expect("the body");
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("answer");
    });
    let dir = TempDir::new().expect("temp dir");
    machine(dir.path(), &url);
    let mut uplink = Uplink::load(dir.path()).expect("load");
    let heartbeat = uplink.next_heartbeat(now(), RecorderState::Off);
    let got = uplink
        .send_heartbeat(&uplink.url().expect("url"), &heartbeat)
        .expect("read");
    server.join().expect("server");
    assert_eq!(got, reply);
}

/// The alert is queued with or without a picture: a stick with no screen or no Hub still reports the block.
#[test]
fn a_network_alert_is_queued_even_without_a_picture() {
    let stick = stick();
    let uplink = stick.uplink();
    // The fake executor cannot take a picture, so there is nothing to upload.
    uplink
        .network_alert(
            &stick.queue,
            &FakeExecutor::default(),
            AlertKind::Blocked,
            "chat.example.org:443",
            now(),
        )
        .expect("queued");
    let events = stick.queue.pending().expect("pending");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.kind, EventKind::NetworkAlert);
    assert_eq!(
        events[0].1.payload,
        serde_json::json!({"what": "chat.example.org:443"})
    );
}

#[test]
fn alert_screenshot_ids_distinguish_kind_and_never_collide_in_same_second() {
    let blocked_a = alert_screenshot_id(AlertKind::Blocked, now());
    let blocked_b = alert_screenshot_id(AlertKind::Blocked, now());
    let outside = alert_screenshot_id(AlertKind::Outside, now());
    assert!(blocked_a.starts_with("alert-blocked-"));
    assert!(outside.starts_with("alert-outside-"));
    assert_ne!(blocked_a, blocked_b);
    assert_ne!(blocked_a, outside);
}

#[test]
fn enrolment_pending_skips_screenshot_upload_and_alert_picture() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    let key = ck_crypto::ConfigSigningKey::generate();
    fs::create_dir_all(root.join("etc/ck")).expect("etc/ck");
    fs::write(
        root.join("etc/ck/config-public-keys"),
        format!("{}\n", key.verifying_key().to_base64()),
    )
    .expect("keys");
    let config_raw = r#"{"schema":3,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","enrolment_code":"ABCD-EFGH-JKLM-NPQR-STUV","team":"Team A","site":"Lab 1","recording":{"mode":"low"},"api":{"url":"http://127.0.0.1:9","heartbeat_s":15}}"#;
    fs::create_dir_all(root.join("ck-config")).expect("ckconfig");
    fs::write(root.join("ck-config/config.json"), config_raw).expect("enrolment config");
    fs::write(
        root.join("ck-config/config.json.sig"),
        key.sign(config_raw.as_bytes()).to_file_text(),
    )
    .expect("enrolment sig");
    let cfg_root = ck_agent_config::Root::new(root);
    let loaded = ck_agent_config::load(&cfg_root).expect("load enrolment config");
    ck_agent_config::apply_basics(&cfg_root, &loaded).expect("apply enrolment config");

    let queue = Queue::open(root.join("var/lib/ck/queue")).expect("queue");
    let uplink = Uplink::load(root).expect("load");
    assert!(uplink.enrolment_pending().expect("pending"));
    assert!(matches!(
        uplink.upload_screenshot("shot-1", b"jpeg"),
        Err(RecordingError::EnrolmentPending)
    ));

    let camera = Camera::default();
    uplink
        .network_alert(&queue, &camera, AlertKind::Outside, "outside", now())
        .expect("queued");
    assert_eq!(
        *camera.0.lock().expect("lock"),
        0,
        "must not capture picture while enrolment is pending"
    );
    let events = queue.pending().expect("pending");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.payload, serde_json::json!({"what": "outside"}));
}

fn events(queue: &Queue, kind: EventKind) -> Vec<serde_json::Value> {
    queue
        .pending()
        .expect("pending")
        .into_iter()
        .filter(|(_, event)| event.kind == kind)
        .map(|(_, event)| event.payload)
        .collect()
}

fn pause(id: &str, minutes: u16) -> SignedCommand {
    signed(command(
        id,
        Action::Pause {
            minutes,
            reason: Some("Power cut in the hall".to_owned()),
        },
    ))
}

#[test]
fn a_pause_locks_with_the_reason_and_resume_unlocks() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let uplink = stick.uplink();
    uplink.process_commands(&stick.queue, &[pause("c-p", 10)], now(), &executor);
    let text = fs::read_to_string(stick.dir.path().join("run/ck/pause.txt")).expect("text");
    assert_eq!(text, "Paused by the organiser\n\nPower cut in the hall");
    assert_eq!(
        events(&stick.queue, EventKind::Pause),
        [serde_json::json!({"state": "started", "command_id": "c-p"})]
    );

    let resume = signed(command("c-r", Action::Resume));
    uplink.process_commands(&stick.queue, &[resume], now(), &executor);
    assert_eq!(
        executor.actions(),
        [Action::LockScreen, Action::UnlockScreen]
    );
    assert!(!stick.dir.path().join("run/ck/pause.txt").exists());
    assert_eq!(
        events(&stick.queue, EventKind::Pause)[1],
        serde_json::json!({"state": "ended"})
    );
}

#[test]
fn a_second_pause_and_a_resume_without_a_pause_fail() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let uplink = stick.uplink();
    let resume = signed(command("c-r", Action::Resume));
    let first = [resume, pause("c-1", 10), pause("c-2", 5)];
    let ran = uplink.process_commands(&stick.queue, &first, now(), &executor);
    assert_eq!(ran, 1);
    assert_eq!(executor.actions(), [Action::LockScreen]);
    assert_eq!(events(&stick.queue, EventKind::Pause).len(), 1);
}

#[test]
fn a_pause_ends_by_itself_even_after_a_restart() {
    let stick = stick();
    let executor = FakeExecutor::default();
    stick
        .uplink()
        .process_commands(&stick.queue, &[pause("c-p", 10)], now(), &executor);
    // A new Uplink stands for the restarted agent: the state comes from the file.
    let restarted = stick.uplink();
    restarted.end_pause_if_due(&stick.queue, &executor, at("2026-11-18T10:10:59Z"));
    assert_eq!(executor.actions(), [Action::LockScreen]);
    restarted.end_pause_if_due(&stick.queue, &executor, at("2026-11-18T10:11:00Z"));
    restarted.end_pause_if_due(&stick.queue, &executor, at("2026-11-18T10:12:00Z"));
    assert_eq!(
        executor.actions(),
        [Action::LockScreen, Action::UnlockScreen]
    );
    assert_eq!(events(&stick.queue, EventKind::Pause).len(), 2);
}

#[test]
fn a_pause_that_cannot_lock_leaves_nothing_behind() {
    let stick = stick();
    let executor = FakeExecutor {
        fail: true,
        ..FakeExecutor::default()
    };
    stick
        .uplink()
        .process_commands(&stick.queue, &[pause("c-p", 10)], now(), &executor);
    assert!(!stick.dir.path().join("run/ck/pause.json").exists());
    assert_eq!(events(&stick.queue, EventKind::Pause).len(), 0);
}

#[test]
fn a_damaged_pause_file_is_ended_by_the_next_round() {
    let stick = stick();
    let executor = FakeExecutor::default();
    let uplink = stick.uplink();
    uplink.process_commands(&stick.queue, &[pause("c-p", 10)], now(), &executor);
    fs::write(stick.dir.path().join("run/ck/pause.json"), "{garbled").expect("damage");
    uplink.end_pause_if_due(&stick.queue, &executor, now());
    assert_eq!(
        executor.actions(),
        [Action::LockScreen, Action::UnlockScreen]
    );
    assert!(!stick.dir.path().join("run/ck/pause.json").exists());
}

#[test]
fn a_failed_resume_is_retried_by_the_next_round() {
    let stick = stick();
    let uplink = stick.uplink();
    uplink.process_commands(
        &stick.queue,
        &[pause("c-p", 120)],
        now(),
        &FakeExecutor::default(),
    );
    let broken = FakeExecutor {
        fail: true,
        ..FakeExecutor::default()
    };
    let resume = signed(command("c-r", Action::Resume));
    uplink.process_commands(&stick.queue, &[resume], now(), &broken);
    let working = FakeExecutor::default();
    uplink.end_pause_if_due(&stick.queue, &working, at("2026-11-18T10:02:00Z"));
    assert_eq!(working.actions(), [Action::UnlockScreen]);
    assert!(!stick.dir.path().join("run/ck/pause.json").exists());
}

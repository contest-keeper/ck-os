use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc;
use std::thread;

use tempfile::TempDir;

fn stick(root: &Path, url: &str) {
    let file = root.join("etc/ck/config.json");
    fs::create_dir_all(file.parent().expect("parent")).expect("folder");
    fs::write(
        file,
        format!(
            r#"{{"schema":1,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"the-secret",
                "team":"Team A","site":"Lab 1","api":{{"url":"{url}","heartbeat_s":15}}}}"#
        ),
    )
    .expect("settings");
}

fn uplink(root: &Path, proxy: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ck-agent"));
    command.args(["uplink", "--once", "--root"]).arg(root);
    if let Some(proxy) = proxy {
        for variable in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            command.env(variable, proxy);
        }
    }
    command.output().expect("run ck-agent")
}

/// Answers one request with `status` and hands back what arrived.
fn one_shot_hub(status: u16, body: Vec<u8>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        loop {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut data = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = stream.read(&mut buffer).expect("read");
                data.extend_from_slice(&buffer[..read]);
                if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                    let length: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if data.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            if data.starts_with(b"POST /api/v1/stick/session ") {
                stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .expect("reply from an older Hub");
                continue;
            }
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(reply.as_bytes()).expect("reply");
            stream.write_all(&body).expect("reply body");
            sender
                .send(String::from_utf8_lossy(&data).into_owned())
                .expect("send");
            break;
        }
    });
    (url, receiver)
}

#[test]
fn sends_one_signed_heartbeat_and_ignores_the_proxy_settings() {
    let (url, received) = one_shot_hub(200, Vec::new());
    let dir = TempDir::new().expect("temp dir");
    stick(dir.path(), &url);

    // A proxy that nothing listens on: the heartbeat must still arrive, because it goes direct.
    let result = uplink(dir.path(), Some("http://127.0.0.1:9"));
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let request = received.recv().expect("a request reached the Hub");
    assert!(request.starts_with("POST /api/v1/heartbeat "), "{request}");
    assert!(request.to_lowercase().contains("x-ck-stick: 03c9f556"));
    assert!(request.to_lowercase().contains("x-ck-signature: "));
    assert!(
        !request.contains("the-secret"),
        "the secret is only used to sign"
    );
    let log = String::from_utf8_lossy(&result.stderr);
    assert!(log.contains("first heartbeat was accepted"), "{log}");
    assert!(!log.contains("the-secret"));
}

#[test]
fn publishes_the_hub_clock_for_the_desktop_and_preserves_it_without_a_new_sample() {
    let reply = br#"{"hub_time":"2026-12-09T10:00:00Z"}"#.to_vec();
    let (url, received) = one_shot_hub(200, reply);
    let dir = TempDir::new().expect("temp dir");
    stick(dir.path(), &url);
    let settings = dir.path().join("etc/ck/config.json");
    let mut config: serde_json::Value =
        serde_json::from_slice(&fs::read(&settings).expect("config")).expect("settings JSON");
    let window = serde_json::json!({"start":"2026-12-09T09:30:00Z","end":"2026-12-09T11:00:00Z"});
    config["contest_window"] = window.clone();
    fs::write(&settings, config.to_string()).expect("contest settings");

    assert!(uplink(dir.path(), None).status.success());
    let request = received.recv().expect("heartbeat");
    let (_, body) = request.split_once("\r\n\r\n").expect("request body");
    let heartbeat: ck_protocol::Heartbeat = serde_json::from_str(body).expect("heartbeat JSON");
    assert!(
        heartbeat
            .capabilities
            .iter()
            .any(|name| name == ck_protocol::capability::COUNTDOWN)
    );
    assert!(
        heartbeat
            .capabilities
            .iter()
            .any(|name| name == ck_protocol::capability::DEVICES)
    );
    let queue = ck_agent_uplink::Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
    let report: ck_protocol::DeviceReport = queue
        .pending()
        .expect("events")
        .into_iter()
        .find(|(_, event)| event.kind == ck_protocol::EventKind::Devices)
        .map(|(_, event)| serde_json::from_value(event.payload).expect("device report"))
        .expect("a boot device report");
    assert_eq!(report.trigger, ck_protocol::DeviceTrigger::Boot);
    assert_eq!(
        heartbeat.devices_sha256,
        Some(ck_protocol::devices_sha256(&report.devices))
    );
    let path = dir.path().join("run/ck/countdown.json");
    let countdown = ck_countdown::Countdown::read(&path).expect("countdown");
    assert_eq!(
        serde_json::to_value(countdown.window).expect("window JSON"),
        window
    );
    assert!(!countdown.approx);
    let corrected = countdown.time(heartbeat.sent_at);
    let hub = "2026-12-09T10:00:00Z"
        .parse::<ck_protocol::Timestamp>()
        .expect("hub time");
    assert!((corrected - hub.as_offset_date_time()).abs() < time::Duration::seconds(2));

    let (url, received) = one_shot_hub(200, Vec::new());
    config["api"]["url"] = url.into();
    fs::write(&settings, config.to_string()).expect("next Hub answer");
    assert!(uplink(dir.path(), None).status.success());
    let request = received.recv().expect("next heartbeat");
    let (_, body) = request.split_once("\r\n\r\n").expect("request body");
    let heartbeat: ck_protocol::Heartbeat = serde_json::from_str(body).expect("heartbeat JSON");
    assert_eq!(heartbeat.clock_offset_ms, Some(-countdown.offset_ms));
    assert_eq!(ck_countdown::Countdown::read(&path), Some(countdown));
}

#[test]
fn unsigned_hub_time_does_not_make_an_expired_contest_window_command_current() {
    use ck_protocol::{
        Action, Command, CommandAck, EventKind, HeartbeatReply, Refusal, StickId, Token,
    };

    let signed = ck_crypto::sign_command(
        &Token::new("the-secret"),
        Command {
            id: "expired-window".to_owned(),
            stick_id: StickId::parse("03c9f556").expect("stick"),
            issued_at: "2024-12-09T10:00:00Z".parse().expect("issued"),
            expires_at: "2024-12-09T10:05:00Z".parse().expect("expiry"),
            action: Action::SetContestWindow {
                start: "2024-12-09T09:00:00Z".parse().expect("start"),
                end: "2024-12-09T12:00:00Z".parse().expect("end"),
            },
        },
    );
    let reply = HeartbeatReply {
        commands: vec![signed],
        hub_time: Some("2024-12-09T10:02:00Z".parse().expect("Hub clock")),
    };
    let (url, received) = one_shot_hub(200, serde_json::to_vec(&reply).expect("reply"));
    let dir = TempDir::new().expect("temp dir");
    stick(dir.path(), &url);
    assert!(uplink(dir.path(), None).status.success());
    received.recv().expect("heartbeat");
    assert!(!dir.path().join("run/ck/countdown.json").exists());
    let queue = ck_agent_uplink::Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
    let ack = queue
        .pending()
        .expect("queued ack")
        .into_iter()
        .find(|(_, event)| event.kind == EventKind::CommandAck)
        .expect("ack");
    let ack: CommandAck = serde_json::from_value(ack.1.payload).expect("ack JSON");
    assert_eq!(ack.refusal, Some(Refusal::Expired));
}

#[test]
fn announces_self_test_and_queues_the_boot_result() {
    let (url, received) = one_shot_hub(200, Vec::new());
    let dir = TempDir::new().expect("temp dir");
    stick(dir.path(), &url);
    let boot = dir.path().join("proc/sys/kernel/random/boot_id");
    fs::create_dir_all(boot.parent().expect("boot folder")).expect("create boot folder");
    fs::write(boot, "boot-1\n").expect("boot id");

    let result = uplink(dir.path(), None);
    assert_eq!(result.status.code(), Some(0));
    let request = received.recv().expect("heartbeat");
    let (_, body) = request.split_once("\r\n\r\n").expect("request body");
    let heartbeat: ck_protocol::Heartbeat = serde_json::from_str(body).expect("heartbeat JSON");
    assert!(
        heartbeat
            .capabilities
            .iter()
            .any(|name| name == ck_protocol::capability::SELF_TEST)
    );

    let queue = ck_agent_uplink::Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
    let events = queue.pending().expect("events");
    let (_, event) = events
        .iter()
        .find(|(_, event)| event.kind == ck_protocol::EventKind::SelfTest)
        .expect("self-test event");
    let report: ck_protocol::SelfTestReport =
        serde_json::from_value(event.payload.clone()).expect("report");
    assert_eq!(report.trigger, ck_protocol::SelfTestTrigger::Boot);
    assert!(
        report
            .checks
            .iter()
            .any(|check| check.name == "hub" && check.ok)
    );
}

#[test]
fn runs_one_signed_self_test_command_and_persists_its_cooldown() {
    use ck_protocol::{
        AckResult, Action, Command, CommandAck, EventKind, HeartbeatReply, SelfTestReport,
        SelfTestTrigger, StickId, Timestamp, Token,
    };

    let at = time::OffsetDateTime::now_utc();
    let command = |id: &str, key: &str| {
        ck_crypto::sign_command(
            &Token::new(key),
            Command {
                id: id.to_owned(),
                stick_id: StickId::parse("03c9f556").expect("stick id"),
                issued_at: Timestamp::from(at),
                expires_at: Timestamp::from(at + time::Duration::minutes(2)),
                action: Action::SelfTest,
            },
        )
    };
    let dir = TempDir::new().expect("temp dir");
    let boot = dir.path().join("proc/sys/kernel/random/boot_id");
    fs::create_dir_all(boot.parent().expect("boot folder")).expect("create boot folder");
    fs::write(boot, "boot-1\n").expect("boot id");
    for commands in [
        vec![
            command("forged", "other-key"),
            command("first", "the-secret"),
            command("second", "the-secret"),
        ],
        vec![command("after-restart", "the-secret")],
    ] {
        let body = serde_json::to_vec(&HeartbeatReply {
            commands,
            ..HeartbeatReply::default()
        })
        .expect("reply JSON");
        let (url, _received) = one_shot_hub(200, body);
        stick(dir.path(), &url);
        let result = uplink(dir.path(), None);
        assert_eq!(result.status.code(), Some(0));
    }

    let queue = ck_agent_uplink::Queue::open(dir.path().join("var/lib/ck/queue")).expect("queue");
    let events = queue.pending().expect("events");
    let triggers: Vec<_> = events
        .iter()
        .filter(|(_, event)| event.kind == EventKind::SelfTest)
        .map(|(_, event)| {
            serde_json::from_value::<SelfTestReport>(event.payload.clone())
                .expect("report")
                .trigger
        })
        .collect();
    assert_eq!(triggers, [SelfTestTrigger::Boot, SelfTestTrigger::Command]);
    let acknowledgments: Vec<_> = events
        .into_iter()
        .filter(|(_, event)| event.kind == EventKind::CommandAck)
        .map(|(_, event)| {
            serde_json::from_value::<CommandAck>(event.payload)
                .expect("ack")
                .result
        })
        .collect();
    assert_eq!(
        acknowledgments,
        [
            AckResult::Refused,
            AckResult::Ok,
            AckResult::Failed,
            AckResult::Failed
        ]
    );
}

#[test]
fn a_refusing_hub_is_a_failure_and_a_stick_with_no_server_or_settings_stops_quietly() {
    let (url, _received) = one_shot_hub(401, Vec::new());
    let dir = TempDir::new().expect("temp dir");
    stick(dir.path(), &url);
    assert_eq!(uplink(dir.path(), None).status.code(), Some(1));

    let no_server = TempDir::new().expect("temp dir");
    stick(no_server.path(), "");
    let result = uplink(no_server.path(), None);
    assert_eq!(result.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&result.stderr).contains("no server"));

    let unconfigured = TempDir::new().expect("temp dir");
    assert_eq!(uplink(unconfigured.path(), None).status.code(), Some(0));

    let broken = TempDir::new().expect("temp dir");
    let file = broken.path().join("etc/ck/config.json");
    fs::create_dir_all(file.parent().expect("parent")).expect("folder");
    fs::write(file, "{ not json").expect("write");
    assert_eq!(uplink(broken.path(), None).status.code(), Some(1));
}

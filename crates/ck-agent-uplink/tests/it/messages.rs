use std::fs;
use std::time::{Duration, Instant};

use ck_agent_uplink::{Queue, Sender, Uplink, keep_message};
use ck_protocol::{EventKind, Timestamp};
use serde_json::json;
use tempfile::TempDir;

fn at() -> Timestamp {
    "2026-11-18T10:01:00Z".parse().expect("time")
}

/// Everything the window sends is untrusted: only a plain message becomes an event, and not too many.
#[test]
fn the_desk_takes_plain_messages_and_refuses_the_rest() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("etc/ck")).expect("folder");
    fs::write(
        root.join("etc/ck/config.json"),
        r#"{"schema":2,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"s",
            "team":"Team A","site":"Lab 1","api":{"url":"http://127.0.0.1:9"}}"#,
    )
    .expect("settings");
    let queue_folder = root.join("var/lib/ck/queue");
    let mut desk = Uplink::load(root)
        .expect("load")
        .desk(Queue::open(&queue_folder).expect("queue"));
    keep_message(root, Sender::Organisers, "Lunch at noon", at()).expect("kept");

    let start = Instant::now();
    let long = "x".repeat(501);
    for bad in [
        b"not json".to_vec(),
        vec![b' '; 100_000],
        json!({"message": ""}).to_string().into_bytes(),
        json!({"message": "a\u{1b}[2J"}).to_string().into_bytes(),
        json!({ "message": long }).to_string().into_bytes(),
        json!({"message": "hi", "path": "/etc/shadow"})
            .to_string()
            .into_bytes(),
    ] {
        assert!(desk.answer(&bad, start, at()).error.is_some());
    }
    let send = json!({"message": " Help,\r\nplease "}).to_string();
    for _ in 0..5 {
        assert_eq!(desk.answer(send.as_bytes(), start, at()).error, None);
    }
    assert!(desk.answer(send.as_bytes(), start, at()).error.is_some());
    let later = desk.answer(send.as_bytes(), start + Duration::from_secs(61), at());
    assert_eq!(later.error, None);

    let events = Queue::open(&queue_folder)
        .expect("queue")
        .pending()
        .expect("pending");
    assert_eq!(events.len(), 6);
    assert_eq!(events[0].1.kind, EventKind::Message);
    assert_eq!(events[0].1.payload, json!({"text": "Help,\nplease"}));
    let read = desk.answer(b"{}", start, at()).messages;
    assert_eq!(read.len(), 7);
    assert_eq!(read[0].from, Sender::Organisers);
    assert_eq!(read[6].id, 7);
    assert_eq!(read[6].from, Sender::Team);
}

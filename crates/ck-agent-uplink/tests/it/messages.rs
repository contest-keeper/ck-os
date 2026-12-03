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

/// The name is asked only while the settings carry the protocol's default, and is taken once.
#[test]
fn a_team_is_named_once_until_a_reset() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("etc/ck")).expect("folder");
    let settings = |team: &str| {
        let file = format!(
            r#"{{"schema":2,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"s",
                "team":"{team}","site":"Lab 1","api":{{"url":"http://127.0.0.1:9"}}}}"#
        );
        fs::write(root.join("etc/ck/config.json"), file).expect("settings");
        Uplink::load(root)
            .expect("load")
            .desk(Queue::open(root.join("var/lib/ck/queue")).expect("queue"))
    };
    let start = Instant::now();
    let name = |team: &str| {
        json!({ "team": team, "person": "Ana Pop" })
            .to_string()
            .into_bytes()
    };

    let named = settings("Team A").answer(&name("Other"), start, at());
    assert!(!named.ask_team && named.error.is_some());

    let mut desk = settings("default team");
    assert!(desk.answer(b"{}", start, at()).ask_team);
    for bad in ["  ", "default team", "a\nb", &"x".repeat(65)] {
        assert!(
            desk.answer(&name(bad), start, at()).error.is_some(),
            "{bad:?}"
        );
    }
    // Both names are required: a team without a person, or a person that is blank or hostile, is refused.
    for bad in [
        json!({"team": "The Segfaults"}),
        json!({"team": "The Segfaults", "person": "  "}),
        json!({"team": "The Segfaults", "person": "a
b"}),
        json!({"team": "The Segfaults", "person": "x".repeat(65)}),
        json!({"team": "The Segfaults", "person": 7}),
    ] {
        assert!(
            desk.answer(bad.to_string().as_bytes(), start, at())
                .error
                .is_some(),
            "{bad}"
        );
    }
    let taken = desk.answer(&name(" The Segfaults "), start, at());
    assert_eq!((taken.error, taken.ask_team), (None, false));
    // The reply may have been lost: the same name asked again still succeeds, without a second event.
    let repeated = desk.answer(&name("The Segfaults"), start, at());
    assert_eq!(repeated.error, None);
    // Other names are refused once they are saved.
    let other = json!({"team": "The Segfaults", "person": "Someone Else"}).to_string();
    assert!(desk.answer(other.as_bytes(), start, at()).error.is_some());
    // After a restart of the agent too.
    let again = settings("default team").answer(&name("Other"), start, at());
    assert!(!again.ask_team && again.error.is_some());

    let events = Queue::open(root.join("var/lib/ck/queue"))
        .expect("queue")
        .pending()
        .expect("pending");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.kind, EventKind::Team);
    assert_eq!(
        events[0].1.payload,
        json!({"team": "The Segfaults", "person": "Ana Pop"})
    );
}

/// The name is queued before it is saved: when saving fails, the retry saves the queued name, not a new one.
#[test]
fn a_queued_team_name_is_saved_on_retry_and_queued_once() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("etc/ck")).expect("folder");
    fs::write(
        root.join("etc/ck/config.json"),
        r#"{"schema":2,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"s",
            "team":"default team","site":"Lab 1","api":{"url":"http://127.0.0.1:9"}}"#,
    )
    .expect("settings");
    let mut desk = Uplink::load(root)
        .expect("load")
        .desk(Queue::open(root.join("var/lib/ck/queue")).expect("queue"));
    let start = Instant::now();
    let name = |team: &str, person: &str| {
        json!({ "team": team, "person": person })
            .to_string()
            .into_bytes()
    };

    // A folder where the file belongs makes the save fail after the event was queued.
    let file = root.join("var/lib/ck/messages/team");
    fs::create_dir_all(&file).expect("blocker");
    let first = desk.answer(&name("First", "Ana Pop"), start, at());
    assert!(first.error.is_some() && first.ask_team);
    fs::remove_dir(&file).expect("unblock");

    let retry = desk.answer(&name("Second", "Someone Else"), start, at());
    assert_eq!((retry.error, retry.ask_team), (None, false));
    assert_eq!(fs::read_to_string(&file).expect("saved"), "First");
    let person = root.join("var/lib/ck/messages/person");
    assert_eq!(fs::read_to_string(person).expect("saved"), "Ana Pop");
    let events = Queue::open(root.join("var/lib/ck/queue"))
        .expect("queue")
        .pending()
        .expect("pending");
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].1.payload,
        json!({"team": "First", "person": "Ana Pop"})
    );
}

/// The agent restarts after a failed save: the new desk finishes the pair that was chosen first.
#[test]
fn a_restart_after_a_failed_save_keeps_the_first_pair_and_queues_it_once() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("etc/ck")).expect("folder");
    fs::write(
        root.join("etc/ck/config.json"),
        r#"{"schema":2,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"s",
            "team":"default team","site":"Lab 1","api":{"url":"http://127.0.0.1:9"}}"#,
    )
    .expect("settings");
    let desk = || {
        Uplink::load(root)
            .expect("load")
            .desk(Queue::open(root.join("var/lib/ck/queue")).expect("queue"))
    };
    let names = |team: &str, person: &str| {
        json!({ "team": team, "person": person })
            .to_string()
            .into_bytes()
    };
    let start = Instant::now();

    let file = root.join("var/lib/ck/messages/team");
    fs::create_dir_all(&file).expect("blocker");
    assert!(
        desk()
            .answer(&names("First", "Ana Pop"), start, at())
            .error
            .is_some()
    );
    fs::remove_dir(&file).expect("unblock");

    let retry = desk().answer(&names("Second", "Someone Else"), start, at());
    assert_eq!((retry.error, retry.ask_team), (None, false));
    assert_eq!(fs::read_to_string(&file).expect("saved"), "First");
    let person = root.join("var/lib/ck/messages/person");
    assert_eq!(fs::read_to_string(person).expect("saved"), "Ana Pop");
    let events = Queue::open(root.join("var/lib/ck/queue"))
        .expect("queue")
        .pending()
        .expect("pending");
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].1.payload,
        json!({"team": "First", "person": "Ana Pop"})
    );
}

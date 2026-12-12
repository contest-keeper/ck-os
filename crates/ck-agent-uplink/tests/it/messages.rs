use std::fs;
use std::time::{Duration, Instant};

use ck_agent_uplink::{Queue, Sender, Uplink, keep_message};
use ck_protocol::{EventKind, IdentityRequired, Timestamp};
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

fn desk_with(root: &std::path::Path, extra: &str) -> ck_agent_uplink::Desk {
    fs::create_dir_all(root.join("etc/ck")).expect("folder");
    let file = format!(
        r#"{{"schema":2,"stick_id":"03c9f556","created_at":"2026-11-10T15:22","token":"s",
            "team":"Team A","site":"Lab 1",{extra}"api":{{"url":"http://127.0.0.1:9"}}}}"#
    );
    fs::write(root.join("etc/ck/config.json"), file).expect("settings");
    Uplink::load(root)
        .expect("load")
        .desk(Queue::open(root.join("var/lib/ck/queue")).expect("queue"))
}

fn queued(root: &std::path::Path) -> Vec<(EventKind, serde_json::Value)> {
    let events = Queue::open(root.join("var/lib/ck/queue"))
        .expect("queue")
        .pending()
        .expect("pending");
    events
        .into_iter()
        .map(|(_, event)| (event.kind, event.payload))
        .collect()
}

/// Exactly one name is asked, per the mode; `none` asks nothing and takes nothing.
#[test]
fn only_the_mode_in_force_is_asked_and_it_is_taken_once() {
    let start = Instant::now();
    let say = |text: &str| json!({ "identity": text }).to_string().into_bytes();

    let dir = TempDir::new().expect("temp dir");
    let mut none = desk_with(dir.path(), "");
    assert_eq!(
        none.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::None
    );
    assert!(none.answer(&say("Ana"), start, at()).error.is_some());

    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    let mut desk = desk_with(root, r#""identity_required":"name","#);
    assert_eq!(
        desk.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Name
    );
    // Hostile or empty answers are refused and nothing is queued.
    for bad in ["  ", "a\nb", &"x".repeat(65)] {
        assert!(
            desk.answer(&say(bad), start, at()).error.is_some(),
            "{bad:?}"
        );
    }
    for bad in [
        json!({"identity": 7}),
        json!({"name": "Ana"}),
        json!({"team": "T"}),
    ] {
        assert!(
            desk.answer(bad.to_string().as_bytes(), start, at())
                .error
                .is_some()
        );
    }
    let taken = desk.answer(&say(" Ana Pop "), start, at());
    assert_eq!(
        (taken.error, taken.ask_identity),
        (None, IdentityRequired::None)
    );
    // A lost reply: the same answer again succeeds without a second event; another one is refused.
    assert_eq!(desk.answer(&say("Ana Pop"), start, at()).error, None);
    assert!(desk.answer(&say("Someone"), start, at()).error.is_some());
    assert_eq!(
        queued(root),
        [(EventKind::Name, json!({"name": "Ana Pop"}))]
    );
    // After an agent restart it is not asked again.
    let mut again = desk_with(root, r#""identity_required":"name","#);
    assert_eq!(
        again.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::None
    );
}

#[test]
fn a_team_name_is_asked_alone_and_the_default_name_is_refused() {
    let start = Instant::now();
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    let mut desk = desk_with(root, r#""identity_required":"team","#);
    let say = |text: &str| json!({ "identity": text }).to_string().into_bytes();
    assert_eq!(
        desk.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Team
    );
    assert!(
        desk.answer(&say("default team"), start, at())
            .error
            .is_some()
    );
    assert_eq!(desk.answer(&say("The Segfaults"), start, at()).error, None);
    assert_eq!(
        queued(root),
        [(EventKind::Team, json!({"team": "The Segfaults"}))]
    );
}

/// The Hub changes the mode: it is asked again at the next boot, as the new kind, and a failed save is retried
/// without a second event.
#[test]
fn a_new_mode_from_the_hub_asks_again_and_a_failed_save_queues_once() {
    let start = Instant::now();
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    let say = |text: &str| json!({ "identity": text }).to_string().into_bytes();
    let mut desk = desk_with(root, r#""identity_required":"name","#);
    assert_eq!(desk.answer(&say("Ana"), start, at()).error, None);

    ck_agent_uplink::keep_identity_required(root, IdentityRequired::Team).expect("kept");
    assert!(root.join("var/lib/ck/messages/identity-required").exists());
    // Existing Desk picks up the mode change dynamically without a restart.
    assert_eq!(
        desk.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Team
    );
    let mut desk = desk_with(root, r#""identity_required":"name","#);
    assert_eq!(
        desk.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Team
    );
    // A folder where the marker belongs makes the save fail after the event was queued.
    let marker = root.join("var/lib/ck/messages/identity");
    fs::remove_file(&marker).expect("old marker");
    fs::create_dir_all(&marker).expect("blocker");
    assert!(desk.answer(&say("Team B"), start, at()).error.is_some());
    fs::remove_dir(&marker).expect("unblock");
    // The flush may have sent the event and moved it out of the queue by now: the retry must not queue it again.
    let queue = root.join("var/lib/ck/queue");
    let mut events: Vec<_> = fs::read_dir(&queue)
        .expect("queue")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("event-"))
        .collect();
    events.sort_by_key(fs::DirEntry::file_name);
    fs::remove_file(events.last().expect("the team event").path()).expect("archived");
    assert_eq!(desk.answer(&say("Team B"), start, at()).error, None);
    let kinds: Vec<_> = queued(root).into_iter().map(|(kind, _)| kind).collect();
    assert_eq!(kinds, [EventKind::Name]);
}

#[test]
fn identity_mode_reads_legacy_file_until_new_location_is_written() {
    let start = Instant::now();
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();

    // Absent marker falls back to config default (`none`).
    let mut absent = desk_with(root, "");
    assert_eq!(
        absent.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::None
    );

    // Pre-migration marker at `var/lib/ck/identity-required` is honored.
    fs::create_dir_all(root.join("var/lib/ck")).expect("var/lib/ck");
    fs::write(root.join("var/lib/ck/identity-required"), "team\n").expect("legacy marker");
    let mut from_legacy = desk_with(root, "");
    assert_eq!(
        from_legacy.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Team
    );

    // New location overrides the legacy marker once written.
    ck_agent_uplink::keep_identity_required(root, IdentityRequired::Name).expect("kept");
    assert_eq!(
        from_legacy.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Name
    );
}

#[test]
fn identity_reply_bound_to_displayed_mode_rejects_stale_prompt_and_allows_retry() {
    let start = Instant::now();
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    let mut desk = desk_with(root, r#""identity_required":"name","#);
    assert_eq!(
        desk.answer(b"{}", start, at()).ask_identity,
        IdentityRequired::Name
    );

    // Hub switches to Team while the Name dialog is open.
    ck_agent_uplink::keep_identity_required(root, IdentityRequired::Team).expect("kept");
    let stale_reply = json!({ "identity": "Ana", "identity_mode": "name" })
        .to_string()
        .into_bytes();
    let ans = desk.answer(&stale_reply, start, at());
    assert!(ans.error.is_some());
    assert_eq!(ans.ask_identity, IdentityRequired::Team);
    assert_eq!(queued(root), []);

    // Submitting with the updated prompt mode succeeds.
    let team_reply = json!({ "identity": "The Segfaults", "identity_mode": "team" })
        .to_string()
        .into_bytes();
    let ok = desk.answer(&team_reply, start, at());
    assert_eq!(ok.error, None);
    assert_eq!(ok.ask_identity, IdentityRequired::None);

    // Lost-reply retry still succeeds even if the Hub later turns the prompt off.
    ck_agent_uplink::keep_identity_required(root, IdentityRequired::None).expect("kept");
    let retry = desk.answer(&team_reply, start, at());
    assert_eq!(retry.error, None);
    assert_eq!(retry.ask_identity, IdentityRequired::None);
    assert_eq!(
        queued(root),
        [(EventKind::Team, json!({"team": "The Segfaults"}))]
    );
}

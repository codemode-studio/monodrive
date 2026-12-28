use super::*;
use crate::service::Event;
use std::sync::mpsc;

pub(super) fn desk() -> Desk {
    Desk::new(
        Sender::new(|_, _: Event| {}),
        IndexGate::system(),
        Arc::default(),
        Arc::default(),
    )
}

pub(super) fn begin(desk: &Desk, run: u64) {
    lock(&desk.runs).insert(run, Stop::default());
}

#[test]
fn a_reviewed_change_is_handed_over_once_and_not_kept_for_a_dismissed_request() {
    let desk = desk();
    let ask = |run: u64, ask: serde_json::Value| {
        let ask = serde_json::to_vec(&serde_json::json!({ "Plans": { "ask": ask } })).unwrap();
        desk.answer(run, &ask)
    };
    let hold = serde_json::json!({ "Hold": { "change": "{}" } });
    let take = serde_json::json!({ "TakeHeld": { "token": 7 } });
    begin(&desk, 7);
    begin(&desk, 8);
    ask(7, hold.clone()).unwrap().unwrap();
    assert_eq!(ask(8, take.clone()).unwrap().unwrap(), br#""{}""#);
    assert_eq!(ask(8, take.clone()).unwrap().unwrap(), b"null");
    desk.cancel(7);
    assert!(ask(7, hold).is_none());
    assert_eq!(ask(8, take).unwrap().unwrap(), b"null");
}

#[test]
fn a_cancelled_or_ended_run_gets_no_answer() {
    let desk = desk();
    let ask = br#"{"Overview":{"ask":"Env"}}"#;
    begin(&desk, 7);
    assert!(desk.answer(7, ask).is_some());
    desk.cancel(7);
    assert!(desk.answer(7, ask).is_none());
    assert!(desk.answer(9, ask).is_none());
}

#[test]
fn dismissing_a_request_stops_the_mount_it_waits_for() {
    let desk = desk();
    begin(&desk, 7);
    let mount = lock(&desk.runs)[&7].mount.clone();
    assert!(!mount.is_cancelled());
    desk.cancel(7);
    assert!(mount.is_cancelled());
}

#[test]
fn a_quota_crosses_as_blood_reads_a_variants_value() {
    let quota = Some(monodrive_core::cloud::Quota::Free(5));
    assert_eq!(
        serde_json::to_string(&quota).unwrap(),
        r#"{"Free":{"0":5}}"#
    );
}

#[test]
fn markdown_bridge_streams_binary_events_and_fences() {
    let dir = tempfile::tempdir().unwrap();
    let md = dir.path().join("doc.md");
    std::fs::write(&md, "# Hi\n\n```rust\nfn x() {}\n```\n").unwrap();

    let desk = desk();
    begin(&desk, 12);
    let ask_events = serde_json::to_vec(&serde_json::json!({
        "Markdown": { "ask": { "MarkdownEvents": { "path": md } } }
    }))
    .unwrap();
    let events = desk.answer(12, &ask_events).unwrap().unwrap();
    assert!(!events.is_empty());

    let ask_fences = serde_json::to_vec(&serde_json::json!({
        "Markdown": { "ask": { "HighlightFences": { "blocks": [{ "info": "rust", "text": "fn x() {}" }] } } }
    }))
    .unwrap();
    let fences = desk.answer(12, &ask_fences).unwrap().unwrap();
    assert_eq!(u32::from_le_bytes(fences[0..4].try_into().unwrap()), 1);
    assert!(u32::from_le_bytes(fences[4..8].try_into().unwrap()) >= 1);
}

#[test]
fn an_ask_carries_bytes_beside_its_words() {
    let packet = [&[0][..], &4u64.to_le_bytes(), b"{\"a\"", b"\0bytes"].concat();
    assert_eq!(super::unpacked(&packet), (&b"{\"a\""[..], &b"\0bytes"[..]));
    assert_eq!(super::unpacked(b"{}"), (&b"{}"[..], &b""[..]));
}

#[test]
fn a_trash_nothing_has_gone_to_yet_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("files");
    assert!(plans::trash_items(&home, &[]).unwrap().is_empty());
    std::fs::write(&home, "").unwrap();
    assert!(plans::trash_items(&home, &[]).is_err());
}

#[test]
fn leaving_a_server_that_hangs_does_not_wait_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store {
        places: dir.path().join("places.json"),
        recents: dir.path().join("recents.json"),
    };
    store.add_remote("box", None, None).unwrap();
    let (reached, connecting) = mpsc::channel();
    let (release, hung) = mpsc::channel::<()>();
    let (reached, hung) = (Mutex::new(reached), Mutex::new(hung));
    let connector: monodrive_core::remote::Connector = Arc::new(move |_| {
        lock(&reached).send(()).unwrap();
        let _ = lock(&hung).recv();
        Err(monodrive_core::remote::RemoteError::Cancelled)
    });
    let desk = desk();
    let connections = monodrive_core::remote::Connections::new(store.clone(), connector);
    assert!(desk.servers.connections.set(connections).is_ok());
    begin(&desk, 7);
    let ask = serde_json::to_vec(&serde_json::json!({
        "Remote": { "store": store, "ask": { "Kind": { "at": "box:/" } } }
    }))
    .unwrap();
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| desk.answer(7, &ask));
        connecting.recv().unwrap();
        desk.cancel(7);
        assert!(asked.join().unwrap().is_none());
    });
    drop(release);
}

#[test]
fn a_stopped_look_for_duplicates_answers_with_what_it_found_and_verifies_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        std::fs::write(dir.path().join(name), "same bytes").unwrap();
    }
    let stopping: Arc<Mutex<Weak<Desk>>> = Arc::default();
    let desk = Arc::new(Desk::new(
        Sender::new({
            let stopping = Arc::clone(&stopping);
            move |run, event| {
                if let Event::Pages {
                    event: PagesEvent::DuplicatesReading,
                } = event
                {
                    lock(&stopping).upgrade().unwrap().stop(run);
                }
            }
        }),
        IndexGate::system(),
        Arc::default(),
        Arc::default(),
    ));
    *lock(&stopping) = Arc::downgrade(&desk);
    let ask = |run: u64, ask: serde_json::Value| {
        let ask = serde_json::to_vec(&serde_json::json!({ "Space": { "ask": ask } })).unwrap();
        desk.answer(run, &ask).unwrap()
    };
    begin(&desk, 7);
    let look = serde_json::json!({ "Duplicates": { "folder": dir.path(), "least": 1 } });
    let mut found: serde_json::Value = serde_json::from_slice(&ask(7, look).unwrap()).unwrap();
    assert_eq!(found["stopped"], "Cancelled");
    assert_eq!(found["groups"][0]["matched"], "Size");

    // Nothing the window sends back passes for a file core read whole.
    begin(&desk, 8);
    found["groups"][0]["matched"] = "Content".into();
    let trash = [dir.path().join("a")];
    let review = serde_json::json!({ "groups": found["groups"], "trash": trash });
    let refused = ask(8, serde_json::json!({ "ReviewCopies": review }));
    assert!(refused.is_err_and(|why| why.contains("not a verified duplicate")));
    assert!(desk.replies.take(8).is_none());
}

#[test]
fn a_search_that_cannot_run_is_refused_before_the_index_is_asked() {
    let gate = IndexGate::system();
    gate.set_held(true);
    let desk = Desk::new(
        Sender::new(|_, _: Event| {}),
        gate,
        Arc::default(),
        Arc::default(),
    );
    begin(&desk, 7);
    let refused = |text: &str, folder: Option<&str>| {
        let search = serde_json::json!({ "text": text, "contents": false, "folder": folder });
        let ask = serde_json::to_vec(&serde_json::json!({
            "Browse": { "ask": { "Search": { "search": search, "limit": 1 } } }
        }))
        .unwrap();
        desk.answer(7, &ask).unwrap().unwrap_err()
    };
    assert_eq!(
        refused("in:src", None),
        "in:src: give a full path or one starting with ~"
    );
    assert!(refused("size:big", None).starts_with("size:big"));
    assert!(refused(" ", None).starts_with("Enter a name"));
    let waits = refused("in:src", Some("/work"));
    assert!(waits.starts_with("Search starts when"), "{waits}");
}

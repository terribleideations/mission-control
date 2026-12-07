//! Slice 6, the user's pictures: `POST /uploads` on the Mac's port, the phone's and the socket;
//! a message or decision naming them; what the agent receives (full paths in the event, a fixed
//! marker in a later reply's context, `mc inbox read`, `mc item show`); a decision's pictures
//! on the card and when it moves into the thread (TDD section 12, "Sending a picture", "What
//! The agent receives").

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::hub::*;
use common::*;
use mc::model::{ClientKind, Kind, State};
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRpng-bytes";
const JPG: &[u8] = b"\xff\xd8\xff\xe0jpeg-bytes";
/// The limit, written out: a test that used `uploads::MAX_BYTES` would follow a wrong value.
const TEN_MB: usize = 10 * 1024 * 1024;

/// A hub whose store has D-1 (do) and Q-2 (a question with options), both open.
async fn hub(opts: Opts) -> TestHub {
    let (tmp, dir) = fresh();
    let mut store = mc::Store::open(&dir).unwrap();
    store
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            item(
                "Q-2",
                Kind::Question,
                State::Open,
                2,
                "2026-12-01T10:00:00Z",
            )
            .insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(2))?;
            Ok(())
        })
        .unwrap();
    drop(store);
    start_with(tmp, dir, opts).await
}

/// `POST /uploads` on the Mac's port with `body` as the raw request body.
fn upload_req(hub: &TestHub, token: &str, body: &[u8], ctype: &str) -> Req {
    Req::new("POST", "/uploads", &hub.host())
        .header("Origin", &hub.origin())
        .header("Content-Type", ctype)
        .token(token)
        .raw_body(body)
}

async fn upload(hub: &TestHub, token: &str, body: &[u8]) -> String {
    let r = send(hub.port, upload_req(hub, token, body, "image/png")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()["name"].as_str().unwrap().to_string()
}

fn uploads_dir(hub: &TestHub) -> PathBuf {
    hub.dir.join("uploads")
}

fn state_dir(hub: &TestHub) -> PathBuf {
    std::path::absolute(&hub.dir).unwrap()
}

fn message(id: &str, item: Option<&str>, payload: Value) -> Value {
    let mut v = json!({ "id": id, "type": "message", "payload": payload });
    if let Some(i) = item {
        v["itemId"] = json!(i);
    }
    v
}

/// The content the agent's adapter is sent for event `id`, read from the store as the hub would.
fn content_of(hub: &TestHub, id: &str) -> Value {
    let store = hub.store();
    let ev = mc::channel::load_event(store.conn(), id, "id").unwrap();
    let (content, _) =
        mc::channel::delivery_content(store.conn(), &state_dir(hub), &ev, false).unwrap();
    serde_json::from_str(&content).unwrap()
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_uploads_on_the_port_the_phone_and_the_socket() {
    let hub = hub(Opts {
        phone: Some(test_phone()),
        ..Opts::default()
    })
    .await;
    let (mac, _) = hub.pair().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    // The type is the content's: a JPEG sent as image/png is stored as .jpg.
    let r = send(hub.port, upload_req(&hub, &mac, JPG, "image/png")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let name = r.json()["name"].as_str().unwrap().to_string();
    assert!(
        mc::uploads::is_name(&name) && name.ends_with(".jpg"),
        "{name}"
    );
    assert_eq!(r.json().as_object().unwrap().len(), 1, "{}", r.body);
    let file = uploads_dir(&hub).join(&name);
    assert_eq!(fs::read(&file).unwrap(), JPG);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        hub.get(&format!("/uploads/{name}"), Some(&mac)).await.bytes,
        JPG
    );
    // The phone, through tailscale serve.
    let r = send(
        hub.phone_port,
        hub.phone_req("POST", "/uploads")
            .token(&phone)
            .raw_body(PNG),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.json()["name"].as_str().unwrap().ends_with(".png"));
    // The window, over the socket: no token there.
    let r = send_unix(
        &hub.sock(),
        Req::new("POST", "/uploads", "localhost").raw_body(PNG),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let sock_name = r.json()["name"].as_str().unwrap().to_string();
    assert!(uploads_dir(&hub).join(&sock_name).is_file());
    // Without a token, with the other device's, or from another origin: refused, nothing
    // stored.
    let before = fs::read_dir(uploads_dir(&hub)).unwrap().count();
    let no_token = Req::new("POST", "/uploads", &hub.host())
        .header("Origin", &hub.origin())
        .raw_body(PNG);
    assert_eq!(send(hub.port, no_token).await.status, 401);
    assert_eq!(
        send(hub.port, upload_req(&hub, &phone, PNG, "image/png"))
            .await
            .status,
        403
    );
    let elsewhere = Req::new("POST", "/uploads", &hub.host())
        .header("Origin", "http://evil.example")
        .token(&mac)
        .raw_body(PNG);
    assert_eq!(send(hub.port, elsewhere).await.status, 403);
    assert_eq!(fs::read_dir(uploads_dir(&hub)).unwrap().count(), before);
    // Only POST at /uploads.
    assert_eq!(hub.get("/uploads", Some(&mac)).await.status, 405);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_picture_says_why_and_stores_nothing() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let mut at_limit = PNG.to_vec();
    at_limit.resize(TEN_MB, 0);
    let mut over = PNG.to_vec();
    over.resize(TEN_MB + 1, 0);
    for (body, status, want) in [
        (
            b"just text".to_vec(),
            400,
            "picture refused: not a PNG, JPEG, GIF or WebP picture (by its content)",
        ),
        (
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            400,
            "picture refused: not a PNG, JPEG, GIF or WebP picture (by its content)",
        ),
        (Vec::new(), 400, "picture refused: empty"),
        (over, 413, "picture refused: over 10 MB"),
    ] {
        let r = send(hub.port, upload_req(&hub, &mac, &body, "image/png")).await;
        assert_eq!(r.status, status, "{want}: {}", r.body);
        assert_eq!(r.json()["error"], want, "{}", r.body);
        let stored = fs::read_dir(uploads_dir(&hub)).map_or(0, |d| d.count());
        assert_eq!(stored, 0, "{want}");
    }
    // Exactly 10 MB, past axum's own 2 MB default: taken.
    let name = upload(&hub, &mac, &at_limit).await;
    assert_eq!(
        fs::metadata(uploads_dir(&hub).join(name)).unwrap().len(),
        TEN_MB as u64
    );
    // Other routes keep their small limits.
    let r = hub
        .post_raw(
            "/presence",
            &mac,
            &json!({ "openItemId": null, "pad": "x".repeat(20_000) }),
        )
        .await;
    assert_eq!(r.status, 413, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_takes_no_query_and_no_head() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let name = upload(&hub, &mac, PNG).await;
    let path = format!("/uploads/{name}");
    assert_eq!(hub.get(&path, Some(&mac)).await.status, 200);
    for q in ["?", "?x=1", "?download"] {
        let r = hub.get(&format!("{path}{q}"), Some(&mac)).await;
        assert_eq!(r.status, 400, "{q}: {}", r.body);
    }
    let head = Req::new("HEAD", &path, &hub.host()).token(&mac);
    let r = send(hub.port, head).await;
    assert_eq!(r.status, 405);
    assert_eq!(r.header("allow"), Some("GET"));
    let r = send_unix(
        &hub.sock(),
        Req::new("GET", &format!("{path}?x"), "localhost"),
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_may_be_pictures_only_and_the_agent_gets_their_paths() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let a = upload(&hub, &mac, PNG).await;
    let b = upload(&hub, &mac, JPG).await;
    // Uploaded six days ago, a draft kept that long: the send restarts its 7 days.
    let six_days = Duration::from_secs(6 * 24 * 3600);
    for n in [&a, &b] {
        fs::File::options()
            .write(true)
            .open(uploads_dir(&hub).join(n))
            .unwrap()
            .set_modified(SystemTime::now() - six_days)
            .unwrap();
    }
    let r = hub
        .post(
            "/events",
            &mac,
            &message("ev-1", Some("D-1"), json!({ "text": "", "images": [a, b] })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    for n in [&a, &b] {
        let age = SystemTime::now()
            .duration_since(modified(&uploads_dir(&hub).join(n)))
            .unwrap_or_default();
        assert!(age < Duration::from_secs(60), "{n}: {age:?}");
    }
    // The thread's message carries the names, with no words.
    let v = hub.get("/items/D-1", Some(&mac)).await.json();
    let m = v["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["from"] == "user")
        .unwrap()
        .clone();
    assert_eq!(m["text"], "");
    assert_eq!(m["images"], json!([a, b]));
    // The agent: the full paths, made by the hub.
    let state = state_dir(&hub);
    let paths = json!([
        state.join("uploads").join(&a),
        state.join("uploads").join(&b)
    ]);
    let c = content_of(&hub, "ev-1");
    assert_eq!(c["type"], "message");
    assert_eq!(c["text"], "");
    assert_eq!(c["images"], paths);
    let (code, inbox) = mc(&hub.dir, &["inbox", "read"]);
    assert_eq!(code, 0, "{inbox}");
    let ev = inbox["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "ev-1")
        .unwrap()
        .clone();
    assert_eq!(ev["payload"]["images"], paths);
    // mc export keeps the names only.
    let exported = export(&hub.dir).to_string();
    assert!(exported.contains(&a) && !exported.contains(state.to_str().unwrap()));
    // A general message with a picture and words.
    let c2 = upload(&hub, &mac, PNG).await;
    let r = hub
        .post(
            "/events",
            &mac,
            &message("ev-2", None, json!({ "text": "Look", "images": [c2] })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        content_of(&hub, "ev-2")["images"],
        json!([state.join("uploads").join(&c2)])
    );
    // A message without pictures has no images key, as before.
    let r = hub
        .post(
            "/events",
            &mac,
            &message("ev-3", None, json!({ "text": "Plain" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(content_of(&hub, "ev-3").get("images").is_none());
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pictures_that_do_not_fit_refuse_the_message_and_save_nothing() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let names: Vec<String> = {
        let mut v = Vec::new();
        for _ in 0..5 {
            v.push(upload(&hub, &mac, PNG).await);
        }
        v
    };
    let gone = "0123456789abcdef0123456789abcdef.png";
    let old = upload(&hub, &mac, PNG).await;
    fs::File::options()
        .write(true)
        .open(uploads_dir(&hub).join(&old))
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(8 * 24 * 3600))
        .unwrap();
    let before = saved(&hub.dir);
    for (payload, field) in [
        (json!({ "text": "x", "images": names }), "payload.images"),
        (
            json!({ "text": "x", "images": [names[0], names[0]] }),
            "payload.images",
        ),
        (
            json!({ "text": "x", "images": ["../mc.db"] }),
            "payload.images",
        ),
        (json!({ "text": "x", "images": [gone] }), "payload.images"),
        (
            json!({ "text": "x", "images": [names[0], old] }),
            "payload.images",
        ),
        (json!({ "text": "x", "images": [] }), "payload"),
        (json!({ "text": "x", "images": "a.png" }), "payload"),
        (json!({ "text": "x", "images": [1] }), "payload"),
        (json!({ "text": "  " }), "payload.text"),
        (json!({ "images": [names[0]] }), "payload"),
    ] {
        let r = hub
            .post(
                "/events",
                &mac,
                &message("ev-x", Some("D-1"), payload.clone()),
            )
            .await;
        assert_eq!(r.status, 400, "{payload}: {}", r.body);
        assert_eq!(r.json()["field"], field, "{payload}: {}", r.body);
        assert!(!r.body.contains("uploads/"), "{}", r.body);
    }
    let r = hub
        .post(
            "/events",
            &mac,
            &message(
                "ev-x",
                Some("D-1"),
                json!({ "text": "x", "images": [gone] }),
            ),
        )
        .await;
    assert_eq!(
        r.json()["error"],
        "picture 1 of 1 is no longer on the hub; attach it again"
    );
    assert_eq!(saved(&hub.dir), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_carries_pictures_to_the_card_and_to_the_agent() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let a = upload(&hub, &mac, PNG).await;
    let b = upload(&hub, &mac, JPG).await;
    let rev = |hub: &TestHub| {
        mc::store::item(hub.store().conn(), "Q-2")
            .unwrap()
            .unwrap()
            .content_rev
    };
    let decide = |id: &str, payload: Value, seen: i64| {
        json!({ "id": id, "type": "decide", "itemId": "Q-2", "payload": payload,
                "seenVersion": seen })
    };
    // Words, when sent, are not empty (an empty Decide sends none); a quick answer takes no
    // pictures.
    for (payload, field) in [
        (json!({ "text": "", "images": [a] }), "payload.text"),
        (json!({ "optionId": "yes", "images": [a] }), "payload"),
    ] {
        let r = hub
            .post(
                "/events",
                &mac,
                &decide("ev-d0", payload.clone(), rev(&hub)),
            )
            .await;
        assert_eq!(r.status, 400, "{payload}: {}", r.body);
        assert_eq!(r.json()["field"], field, "{}", r.body);
    }
    let r = hub
        .post(
            "/events",
            &mac,
            &decide(
                "ev-d1",
                json!({ "text": "Keep it, see the chart", "images": [a, b] }),
                rev(&hub),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The card: under the decision, from /state and /items.
    let state = hub.get("/state", Some(&mac)).await.json();
    let want = format!("\"decisionImages\":[\"{a}\",\"{b}\"]");
    assert!(state.to_string().contains(&want), "{state}");
    let v = hub.get("/items/Q-2", Some(&mac)).await.json();
    assert_eq!(v["item"]["decisionImages"], json!([a, b]), "{v}");
    assert_eq!(v["item"]["decision"]["text"], "Keep it, see the chart");
    // The "Decided" message carries the same pictures, shown in the thread as any reply's.
    let line = v["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["from"] == "user")
        .unwrap()
        .clone();
    assert_eq!(line["text"], "Decided: Keep it, see the chart");
    assert_eq!(line["images"], json!([a, b]), "{line}");
    // The same names as the event's: one file each, never copied (the sweep and "picture
    // expired" apply once).
    let ev = mc::channel::load_event(hub.store().conn(), "ev-d1", "id").unwrap();
    assert_eq!(ev.payload["images"], json!([a, b]));
    let mut files: Vec<String> = fs::read_dir(uploads_dir(&hub))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    let mut want_files = vec![a.clone(), b.clone()];
    want_files.sort();
    assert_eq!(files, want_files);
    // The agent: the words and the paths.
    let st = state_dir(&hub);
    let c = content_of(&hub, "ev-d1");
    assert_eq!(c["text"], "Keep it, see the chart");
    assert_eq!(
        c["images"],
        json!([st.join("uploads").join(&a), st.join("uploads").join(&b)])
    );
    // mc item show: the paths and whether they have expired.
    fs::remove_file(uploads_dir(&hub).join(&b)).unwrap();
    let (code, shown) = mc(&hub.dir, &["item", "show", "Q-2"]);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(
        shown["item"]["decisionImages"],
        json!([
            { "path": st.join("uploads").join(&a), "expired": false },
            { "path": st.join("uploads").join(&b), "expired": true },
        ])
    );
    // Back with a new ask: the decision moves into the thread, saying how many it had.
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "promote", "Q-2"],
        &json!({ "position": 1, "ask": "Keep it for how long?" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("decisionImages").is_none(), "{out}");
    let v = hub.get("/items/Q-2", Some(&mac)).await.json();
    assert!(v["item"].get("decisionImages").is_none(), "{v}");
    let earlier = v["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["text"].as_str().unwrap().starts_with("Earlier ask"))
        .unwrap()
        .clone();
    assert_eq!(
        earlier["text"],
        "Earlier ask: Delete the old table? | Decided (decide): Keep it, see the chart | 2 pictures"
    );
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quick_answer_and_a_plain_decision_have_no_pictures() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let seen = mc::store::item(hub.store().conn(), "Q-2")
        .unwrap()
        .unwrap()
        .content_rev;
    let r = hub
        .post(
            "/events",
            &mac,
            &json!({ "id": "ev-q", "type": "decide", "itemId": "Q-2",
                     "payload": { "optionId": "yes" }, "seenVersion": seen }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = hub.get("/items/Q-2", Some(&mac)).await.json();
    assert!(v["item"].get("decisionImages").is_none(), "{v}");
    let line = v["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["from"] == "user")
        .unwrap()
        .clone();
    assert_eq!(line["text"], "Decided: Delete it");
    assert!(content_of(&hub, "ev-q").get("images").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_reply_marks_earlier_pictures_without_naming_them() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let a = upload(&hub, &mac, PNG).await;
    for (id, payload) in [
        ("ev-1", json!({ "text": "this one", "images": [a] })),
        ("ev-2", json!({ "text": "and?" })),
    ] {
        let r = hub
            .post("/events", &mac, &message(id, Some("D-1"), payload))
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let c = content_of(&hub, "ev-2");
    let msgs = c["context"]["messages"].as_array().unwrap();
    let earlier = msgs.iter().find(|m| m["text"] == "this one").unwrap();
    assert_eq!(earlier["pictures"], json!(true), "{c}");
    assert!(!c.to_string().contains(&a), "{c}");
    assert!(!c.to_string().contains("uploads"), "{c}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_picture_in_the_promote_line_and_a_bad_list_is_refused() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let a = upload(&hub, &mac, PNG).await;
    let seen = || {
        mc::store::item(hub.store().conn(), "Q-2")
            .unwrap()
            .unwrap()
            .content_rev
    };
    // `images` is a list of names when it is there: never empty, never anything but strings.
    for bad in [json!([]), json!([1]), json!("x.png")] {
        let r = hub
            .post(
                "/events",
                &mac,
                &json!({ "id": "ev-bad", "type": "decide", "itemId": "Q-2",
                         "payload": { "text": "Keep it", "images": bad }, "seenVersion": seen() }),
            )
            .await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
        assert_eq!(r.json()["field"], "payload", "{}", r.body);
    }
    let r = hub
        .post(
            "/events",
            &mac,
            &json!({ "id": "ev-one", "type": "decide", "itemId": "Q-2",
                     "payload": { "text": "Keep it", "images": [a] }, "seenVersion": seen() }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let texts = |hub: &TestHub| -> Vec<String> {
        let v = mc::ops::show(hub.store().conn(), "Q-2", true).unwrap();
        v["thread"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["text"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(
        texts(&hub).contains(&"Decided: Keep it".to_string()),
        "{:?}",
        texts(&hub)
    );
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "promote", "Q-2"],
        &json!({ "position": 1, "ask": "For how long?" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(
        texts(&hub).contains(
            &"Earlier ask: Delete the old table? | Decided (decide): Keep it | 1 picture"
                .to_string()
        ),
        "{:?}",
        texts(&hub)
    );
    assert_sound(&hub.dir);
}

#[test]
fn only_the_users_message_may_be_pictures_alone() {
    let names = vec![format!("{}.png", "a".repeat(32))];
    let msg = |from: mc::model::MessageFrom| mc::model::Message {
        id: "m-1".into(),
        at: mc::clock::Timestamp::parse_input("2026-12-01T10:00:00Z").unwrap(),
        from,
        item_id: Some("D-1".into()),
        text: String::new(),
        answers: None,
        relayed_from: None,
        event_id: None,
        images: names.clone(),
    };
    assert!(mc::validate::message(&msg(mc::model::MessageFrom::User)).is_ok());
    let e = mc::validate::message(&msg(mc::model::MessageFrom::Agent)).unwrap_err();
    assert!(e.to_string().contains("text"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decided_message_is_marked_in_the_context_and_reopen_adds_no_line() {
    let hub = hub(Opts::default()).await;
    let (mac, _) = hub.pair().await;
    let a = upload(&hub, &mac, PNG).await;
    let seen = || {
        mc::store::item(hub.store().conn(), "Q-2")
            .unwrap()
            .unwrap()
            .content_rev
    };
    let r = hub
        .post(
            "/events",
            &mac,
            &json!({ "id": "ev-d", "type": "decide", "itemId": "Q-2",
                     "payload": { "text": "Ship the plain one", "images": [a] },
                     "seenVersion": seen() }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = hub
        .post(
            "/events",
            &mac,
            &message("ev-m", Some("Q-2"), json!({ "text": "and the copy?" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The later reply's context: the "Decided" message with the fixed marker, no name, no path.
    let c = content_of(&hub, "ev-m");
    let msgs = c["context"]["messages"].as_array().unwrap();
    let decided = msgs
        .iter()
        .find(|m| m["text"] == "Decided: Ship the plain one")
        .unwrap_or_else(|| panic!("{c}"));
    assert_eq!(decided["pictures"], json!(true), "{c}");
    assert!(!c.to_string().contains(&a), "{c}");
    assert!(!c.to_string().contains("uploads"), "{c}");
    // The paths go only in the decide event itself.
    let d = content_of(&hub, "ev-d");
    assert_eq!(
        d["images"],
        json!([state_dir(&hub).join("uploads").join(&a)])
    );
    // A reopen adds no line; the "Decided" message keeps its pictures, the card shows none.
    let before = mc::ops::show(hub.store().conn(), "Q-2", true).unwrap()["thread"]
        .as_array()
        .unwrap()
        .len();
    let r = hub
        .post(
            "/events",
            &mac,
            &json!({ "id": "ev-r", "type": "reopen", "itemId": "Q-2", "payload": {},
                     "seenVersion": seen() }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = hub.get("/items/Q-2", Some(&mac)).await.json();
    assert!(v["item"].get("decisionImages").is_none(), "{v}");
    let thread = v["thread"].as_array().unwrap();
    assert_eq!(thread.len(), before, "{v}");
    let line = thread
        .iter()
        .find(|m| m["text"] == "Decided: Ship the plain one")
        .unwrap();
    assert_eq!(line["images"], json!([a]));
    assert_sound(&hub.dir);
}

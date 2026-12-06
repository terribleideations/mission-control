//! Thread history in pages: `GET /general` and `GET /items/:id` take `limit` (default 50, at
//! most 200) and `before` (a message id) and answer the newest `limit` messages older than
//! `before`, oldest first, with `more`.

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::Store;
use mc::clock::Timestamp;
use mc::model::{Kind, Message, MessageFrom, State};
use serde_json::{Value, json};

/// `n` messages from the agent in one thread, one second apart from `t0`, named `<prefix>-<i>`.
fn messages(dir: &Path, item: Option<&str>, prefix: &str, n: usize, same_time: bool) {
    let t0 = Timestamp::parse_input("2026-12-02T08:00:00Z").unwrap();
    Store::open(dir)
        .unwrap()
        .write(|tx, _| {
            for i in 0..n {
                let at = if same_time {
                    t0
                } else {
                    t0.plus(time::Duration::seconds(i as i64))
                };
                Message {
                    id: format!("{prefix}-{i:03}"),
                    at,
                    from: MessageFrom::Agent,
                    item_id: item.map(String::from),
                    text: format!("message {i}"),
                    answers: None,
                    relayed_from: None,
                    event_id: None,
                    images: Vec::new(),
                }
                .insert(tx)?;
            }
            Ok(())
        })
        .unwrap();
}

fn ids(v: &Value) -> Vec<String> {
    v["thread"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect()
}

fn names(prefix: &str, range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|i| format!("{prefix}-{i:03}")).collect()
}

async fn hub_with_item() -> TestHub {
    let (tmp, dir) = fresh();
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(1))
        })
        .unwrap();
    start_with(tmp, dir, Opts::default()).await
}

async fn get_ok(hub: &TestHub, token: &str, path: &str) -> Value {
    let r = hub.get(path, Some(token)).await;
    assert_eq!(r.status, 200, "{path}: {}", r.body);
    r.json()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_general_thread_comes_in_pages_newest_first_each_page_in_order() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    messages(&hub.dir, None, "g", 120, false);

    // Default: the newest 50, oldest first, and there are older ones.
    let v = get_ok(&hub, &token, "/general").await;
    assert_eq!(ids(&v), names("g", 70..120));
    assert_eq!(v["more"], true);

    // A limit, then the page before the oldest loaded, until the start.
    let v = get_ok(&hub, &token, "/general?limit=30").await;
    assert_eq!(ids(&v), names("g", 90..120));
    let v = get_ok(&hub, &token, "/general?limit=30&before=g-090").await;
    assert_eq!(ids(&v), names("g", 60..90));
    assert_eq!(v["more"], true);
    let v = get_ok(&hub, &token, "/general?before=g-060&limit=200").await;
    assert_eq!(ids(&v), names("g", 0..60));
    assert_eq!(v["more"], false);
    // Before the very first message: nothing, and no more.
    let v = get_ok(&hub, &token, "/general?before=g-000").await;
    assert_eq!(ids(&v), Vec::<String>::new());
    assert_eq!(v["more"], false);
    // Exactly a page's worth left: no more.
    let v = get_ok(&hub, &token, "/general?before=g-050&limit=50").await;
    assert_eq!(ids(&v), names("g", 0..50));
    assert_eq!(v["more"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_boundary_inside_equal_timestamps_loses_and_repeats_nothing() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    // Eleven messages saved in one millisecond: their saved order decides.
    messages(&hub.dir, None, "t", 11, true);
    let mut all: Vec<String> = Vec::new();
    let mut path = "/general?limit=3".to_string();
    loop {
        let v = get_ok(&hub, &token, &path).await;
        let page = ids(&v);
        all.splice(0..0, page.clone());
        if v["more"] == false {
            break;
        }
        path = format!("/general?limit=3&before={}", page[0]);
    }
    assert_eq!(all, names("t", 0..11));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_paging_parameters_are_refused_with_the_field_and_never_echoed() {
    let hub = hub_with_item().await;
    let (token, _) = hub.pair().await;
    messages(&hub.dir, None, "g", 5, false);
    messages(&hub.dir, Some("D-1"), "d", 5, false);
    for (query, field, secret) in [
        ("limit=0", "limit", ""),
        ("limit=201", "limit", ""),
        ("limit=20177", "limit", "20177"),
        ("limit=abcxyz", "limit", "abcxyz"),
        ("limit=-7", "limit", "-7"),
        ("limit=", "limit", ""),
        ("before=..%2Fqqzz", "before", "qqzz"),
        ("before=nosuchmsgqqzz", "before", "nosuchmsgqqzz"),
        // A message of another thread is not a cursor here.
        ("before=d-002", "before", "d-002"),
        ("limit=5&limit=6", "limit", ""),
        ("sortzz=desc", "query", "sortzz"),
    ] {
        let r = hub.get(&format!("/general?{query}"), Some(&token)).await;
        assert_eq!(r.status, 400, "{query}: {}", r.body);
        let v = r.json();
        assert_eq!(v["field"], field, "{query}: {v}");
        if !secret.is_empty() {
            assert!(!r.body.contains(secret), "{query} echoed: {}", r.body);
        }
    }
    // The item route checks the same way, and its own thread only.
    let r = hub.get("/items/D-1?before=g-002", Some(&token)).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "before");
    let r = hub.get("/items/D-1?limit=999", Some(&token)).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paged_routes_still_need_the_token() {
    let hub = hub_with_item().await;
    for path in [
        "/general?limit=5",
        "/items/D-1?limit=5",
        "/general?before=g-001",
    ] {
        assert_eq!(hub.get(path, None).await.status, 401, "{path}");
        assert_eq!(
            hub.get(path, Some(&"0".repeat(64))).await.status,
            401,
            "{path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_items_thread_is_paged_and_the_rest_of_the_item_is_whole() {
    let hub = hub_with_item().await;
    let (token, _) = hub.pair().await;
    messages(&hub.dir, Some("D-1"), "d", 60, false);
    messages(&hub.dir, None, "g", 3, false);

    let v = get_ok(&hub, &token, "/items/D-1").await;
    assert_eq!(ids(&v), names("d", 10..60));
    assert_eq!(v["more"], true);
    assert_eq!(v["item"]["id"], "D-1");
    assert!(v["item"].get("attention").is_some(), "{}", v["item"]);
    assert!(v["events"].is_array());

    let v = get_ok(&hub, &token, "/items/D-1?before=d-010").await;
    assert_eq!(ids(&v), names("d", 0..10));
    assert_eq!(v["more"], false);
    assert_eq!(v["item"]["id"], "D-1");

    // mc item show prints the last 20, says how many are left out, and names --all.
    let (code, out) = mc(&hub.dir, &["item", "show", "D-1"]);
    assert_eq!(code, 0, "{out}");
    let shown: Vec<String> = out["thread"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap().to_string())
        .collect();
    let all_texts: Vec<String> = {
        let (_, whole) = mc(&hub.dir, &["item", "show", "D-1", "--all"]);
        assert_eq!(whole["thread"].as_array().unwrap().len(), 60);
        assert_eq!(whole["earlier"], 0);
        assert!(whole.get("more").is_none(), "{whole}");
        whole["thread"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["text"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        shown,
        all_texts[40..].to_vec(),
        "the newest 20, oldest first"
    );
    assert_eq!(out["earlier"], 40);
    assert_eq!(
        out["more"],
        "40 earlier messages not shown: mc item show D-1 --all for the whole thread"
    );
}

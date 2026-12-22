//! Slice 6, a picture from the agent: `mc say --image`, the `uploads/` store, `GET /uploads/:name`
//! on the TCP port, the phone's and the socket, and the 7-day sweep (TDD section 12, "A picture
//! from the agent", "Storing a picture").

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::hub::*;
use common::*;
use mc::model::{ClientKind, Kind, State};
use mc::uploads;
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRpng-bytes";
const JPG: &[u8] = b"\xff\xd8\xff\xe0jpeg-bytes";
const GIF: &[u8] = b"GIF87agif-bytes";
const WEBP: &[u8] = b"RIFF\x10\0\0\0WEBPVP8 webp-bytes";
const DAY: Duration = Duration::from_secs(24 * 3600);
/// The limit, written out: a test that used `uploads::MAX_BYTES` would follow a wrong value.
const TEN_MB: usize = 10 * 1024 * 1024;

/// A store with one open do item, D-1.
fn store_with_item() -> (tempfile::TempDir, PathBuf) {
    let (tmp, dir) = fresh();
    let mut store = mc::Store::open(&dir).unwrap();
    store
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(1))?;
            Ok(())
        })
        .unwrap();
    (tmp, dir)
}

/// `mc say` with `--image` for each path and `body` on stdin.
fn say(dir: &Path, images: &[&Path], answers: Option<&str>, body: &Value) -> (i32, Value) {
    let mut args: Vec<String> = vec!["say".into()];
    if let Some(a) = answers {
        args.extend(["--answers".into(), a.into()]);
    }
    for p in images {
        args.extend(["--image".into(), p.to_str().unwrap().into()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, out, _) = mc_in(dir, &args, &body.to_string());
    (code, out)
}

/// The files in `uploads/`, sorted; empty when it is not there.
fn uploaded(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir.join("uploads")) else {
        return Vec::new();
    };
    let mut v: Vec<String> = rd
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
}

/// Sets a file's modification time `ago` before now.
fn age(path: &Path, ago: Duration) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - ago)
        .unwrap();
}

/// The four picture types as files in a temp folder.
fn sources() -> (tempfile::TempDir, [PathBuf; 4]) {
    let src = tempfile::tempdir().unwrap();
    let paths = [
        src.path().join("chart.png"),
        // Names do not matter: the type is the content's.
        src.path().join("photo.bin"),
        src.path().join("anim.gif"),
        src.path().join("shot.webp"),
    ];
    for (p, b) in paths.iter().zip([PNG, JPG, GIF, WEBP]) {
        write(p, b);
    }
    (src, paths)
}

// ---------------------------------------------------------------------------------------------
// mc say --image

#[test]
fn say_with_four_pictures_copies_them_and_the_message_names_them() {
    let (_tmp, dir) = store_with_item();
    let (_src, paths) = sources();
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let (code, out) = say(
        &dir,
        &refs,
        None,
        &json!({ "itemId": "D-1", "text": "The four charts." }),
    );
    assert_eq!(code, 0, "{out}");
    let names: Vec<String> = serde_json::from_value(out["message"]["images"].clone()).unwrap();
    assert_eq!(names.len(), 4, "{out}");
    let exts: Vec<&str> = names.iter().map(|n| n.split('.').nth(1).unwrap()).collect();
    assert_eq!(exts, ["png", "jpg", "gif", "webp"]);
    for n in &names {
        assert!(uploads::is_name(n), "{n}");
    }
    // On disk: exactly those, private, byte for byte.
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(uploaded(&dir), sorted);
    let up = dir.join("uploads");
    assert_eq!(
        fs::metadata(&up).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for (n, want) in names.iter().zip([PNG, JPG, GIF, WEBP]) {
        let p = up.join(n);
        assert_eq!(fs::read(&p).unwrap(), want);
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // The store holds the names only, in order (mc export); mc item show gives the agent each
    // one's full path and whether it has expired.
    let (code, shown) = mc(&dir, &["item", "show", "D-1"]);
    assert_eq!(code, 0, "{shown}");
    let msg = shown["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["text"] == "The four charts.")
        .unwrap_or_else(|| panic!("{shown}"));
    let state = std::path::absolute(&dir).unwrap();
    let listed: Vec<Value> = names
        .iter()
        .map(|n| json!({ "path": state.join("uploads").join(n), "expired": false }))
        .collect();
    assert_eq!(msg["images"], json!(listed));
    // One removed by hand, and all of them a week later: expired.
    fs::remove_file(up.join(&names[1])).unwrap();
    let (_, shown) = mc(&dir, &["item", "show", "D-1"]);
    let msg = shown["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["text"] == "The four charts.")
        .unwrap()
        .clone();
    let expired: Vec<bool> = msg["images"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["expired"].as_bool().unwrap())
        .collect();
    assert_eq!(expired, [false, true, false, false]);
    let exported = export(&dir).to_string();
    assert!(exported.contains(&names[0]), "{exported}");
    assert!(!exported.contains("png-bytes"));
    assert_sound(&dir);
}

#[test]
fn a_message_without_pictures_has_no_images_field_and_a_null_column() {
    let (_tmp, dir) = store_with_item();
    let (code, out) = say(&dir, &[], None, &json!({ "text": "Plain." }));
    assert_eq!(code, 0, "{out}");
    assert!(out["message"].get("images").is_none(), "{out}");
    let raw: Option<String> = rusqlite::Connection::open(dir.join("mc.db"))
        .unwrap()
        .query_row("SELECT images FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(raw, None);
    assert!(!dir.join("uploads").exists());
}

#[test]
fn a_refused_picture_fails_the_whole_command_and_writes_nothing() {
    let (_tmp, dir) = store_with_item();
    let (src, paths) = sources();
    let s = src.path();
    write(&s.join("notes.png"), b"just text, named .png");
    write(
        &s.join("vector.svg"),
        b"<svg xmlns='http://www.w3.org/2000/svg'/>",
    );
    write(&s.join("empty.png"), b"");
    let mut big = PNG.to_vec();
    big.resize(TEN_MB + 1, 0);
    write(&s.join("big.png"), &big);
    let mut at_limit = PNG.to_vec();
    at_limit.resize(TEN_MB, 0);
    write(&s.join("limit.png"), &at_limit);
    fs::create_dir(s.join("folder.png")).unwrap();
    symlink(s.join("missing.png"), s.join("dangling.png")).unwrap();
    symlink(&paths[0], s.join("link.png")).unwrap();
    // A pipe: refused before it is opened, so nothing waits on it.
    let made = std::process::Command::new("mkfifo")
        .arg(s.join("pipe.png"))
        .status()
        .unwrap();
    assert!(made.success());
    let before = export(&dir);
    let body = json!({ "itemId": "D-1", "text": "Look." });
    let p = |n: &str| s.join(n);
    let cases: Vec<(Vec<PathBuf>, &str)> = vec![
        (
            vec![paths[0].clone(), p("notes.png")],
            "--image 2 of 2: not a PNG, JPEG, GIF or WebP picture (by its content)",
        ),
        (
            vec![p("vector.svg")],
            "--image 1 of 1: not a PNG, JPEG, GIF or WebP picture (by its content)",
        ),
        (vec![p("empty.png")], "--image 1 of 1: empty"),
        (
            vec![paths[0].clone(), paths[1].clone(), p("big.png")],
            "--image 3 of 3: over 10 MB",
        ),
        (vec![p("nope.png")], "--image 1 of 1: not found"),
        (
            vec![p("dangling.png")],
            "--image 1 of 1: not a regular file",
        ),
        (vec![p("link.png")], "--image 1 of 1: not a regular file"),
        (vec![p("pipe.png")], "--image 1 of 1: not a regular file"),
        (vec![p("folder.png")], "--image 1 of 1: not a regular file"),
        (
            vec![
                paths[0].clone(),
                paths[1].clone(),
                paths[2].clone(),
                paths[3].clone(),
                paths[0].clone(),
            ],
            "5 --image options, at most 4",
        ),
    ];
    for (files, want) in &cases {
        let refs: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        let (code, out) = say(&dir, &refs, None, &body);
        assert_eq!(code, 2, "{want}: {out}");
        assert_eq!(out["error"], *want, "{out}");
        assert_eq!(out["field"], "image", "{out}");
        // The error names the file by its place, never its path.
        assert!(!out.to_string().contains(s.to_str().unwrap()), "{out}");
        assert_eq!(export(&dir), before, "{want}");
        assert_eq!(uploaded(&dir), Vec::<String>::new(), "{want}");
    }
    // Exactly 10 MB is taken.
    let (code, out) = say(&dir, &[&p("limit.png")], None, &body);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn a_picture_needs_words_and_a_clean_text() {
    let (_tmp, dir) = store_with_item();
    let (_src, paths) = sources();
    let before = export(&dir);
    let png: &[&Path] = &[&paths[0]];
    // No words, words that are only spaces, no text at all, nothing on stdin.
    for body in [
        json!({ "text": "" }),
        json!({ "text": "  \n " }),
        json!({ "itemId": "D-1" }),
    ] {
        let (code, out) = say(&dir, png, None, &body);
        assert_eq!(code, 2, "{body}: {out}");
        assert_eq!(out["field"], "text", "{out}");
    }
    let (code, out, _) = mc_in(&dir, &["say", "--image", paths[0].to_str().unwrap()], "");
    assert_eq!(code, 2, "{out}");
    // A secret in the words: refused before anything is copied, and not repeated.
    let secret = "ghp_".to_string() + &"a1B2c3D4e5F6g7H8i9J0".repeat(2)[..36];
    let (code, out) = say(
        &dir,
        png,
        None,
        &json!({ "text": format!("token {secret}") }),
    );
    assert_eq!(code, 2, "{out}");
    assert!(out["error"].as_str().unwrap().contains("secret"), "{out}");
    assert!(!out.to_string().contains(&secret), "{out}");
    assert_eq!(export(&dir), before);
    assert_eq!(uploaded(&dir), Vec::<String>::new());
}

#[test]
fn a_refused_say_copies_no_picture() {
    let (_tmp, dir) = store_with_item();
    let mut store = mc::Store::open(&dir).unwrap();
    store
        .write(|tx, _| {
            item("D-2", Kind::Do, State::Done, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            Ok(())
        })
        .unwrap();
    drop(store);
    let (_src, paths) = sources();
    let before = export(&dir);
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    // An item that does not exist, and an event that does not.
    let (code, out) = say(
        &dir,
        &refs,
        None,
        &json!({ "itemId": "D-9", "text": "Here." }),
    );
    assert_eq!(code, 2, "{out}");
    let (code, out) = say(&dir, &refs, Some("ev-nope"), &json!({ "text": "Here." }));
    assert_ne!(code, 0, "{out}");
    // Slice 19: a plain say on a done item, and a note in General.
    let (code, out) = say(
        &dir,
        &refs,
        None,
        &json!({ "itemId": "D-2", "text": "Here." }),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("itemId")), "{out}");
    let p = paths[0].to_str().unwrap();
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--note", "--image", p],
        &json!({ "text": "Here." }).to_string(),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("note")), "{out}");
    // A blank relayedFrom.
    let (code, out) = say(
        &dir,
        &refs,
        None,
        &json!({ "text": "Here.", "relayedFrom": "" }),
    );
    assert_eq!(
        (code, out["field"].as_str()),
        (2, Some("relayedFrom")),
        "{out}"
    );
    // Every check runs before a picture is copied: nothing in uploads/, nothing saved.
    assert_eq!(uploaded(&dir), Vec::<String>::new());
    assert_eq!(export(&dir), before);
}

#[test]
fn uploads_that_is_not_a_folder_fails_and_writes_nothing() {
    let (_tmp, dir) = store_with_item();
    let (_src, paths) = sources();
    let elsewhere = tempfile::tempdir().unwrap();
    symlink(elsewhere.path(), dir.join("uploads")).unwrap();
    let before = export(&dir);
    let (code, out) = say(&dir, &[&paths[0]], None, &json!({ "text": "Here." }));
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"].as_str().unwrap().contains("not a folder"),
        "{out}"
    );
    assert_eq!(export(&dir), before);
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[test]
fn say_answers_an_event_with_a_picture() {
    let (_tmp, dir) = store_with_item();
    let (_src, paths) = sources();
    let ev = {
        let mut store = mc::Store::open(&dir).unwrap();
        store
            .write(|tx, now| {
                let e = event(
                    "ev-1",
                    mc::model::EventType::Message,
                    Some("D-1"),
                    mc::model::EventStatus::Delivered,
                    &now.to_string(),
                );
                e.insert(tx)?;
                Ok(e.id)
            })
            .unwrap()
    };
    let (code, out) = say(
        &dir,
        &[&paths[0]],
        Some(&ev),
        &json!({ "itemId": "D-1", "text": "This one." }),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["answered"]["status"], "closed", "{out}");
    assert_eq!(out["message"]["images"].as_array().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------------
// The store: the column, the migration, mc check

#[test]
fn a_v3_store_gains_the_column_and_keeps_its_messages() {
    let (_tmp, dir) = store_with_item();
    assert_eq!(say(&dir, &[], None, &json!({ "text": "Before." })).0, 0);
    {
        // Back to v3's shape for what v4 to v8 change: no images, items.ranked again, the
        // agent's value as it was (`gilfoyle`), in the rows and in the tables' CHECKs, and no
        // focus blocks or read marks, so the store is sound as a v3 store was.
        let conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
        conn.execute_batch(
            "DROP TABLE focus_blocks; \
             DROP TABLE read_marks; \
             ALTER TABLE messages DROP COLUMN images; \
             ALTER TABLE items ADD COLUMN ranked INTEGER NOT NULL DEFAULT 1; \
             PRAGMA ignore_check_constraints = ON; \
             UPDATE items SET added_by = 'gilfoyle' WHERE added_by = 'chief-of-staff'; \
             UPDATE messages SET sender = 'gilfoyle' WHERE sender = 'chief-of-staff'; \
             PRAGMA ignore_check_constraints = OFF; \
             PRAGMA writable_schema = ON; \
             UPDATE sqlite_master SET sql = replace(sql, '''chief-of-staff''', '''gilfoyle''') \
               WHERE name IN ('items', 'messages'); \
             PRAGMA writable_schema = OFF; \
             PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(conn);
        let conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
        let ok: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok", "the v3-shaped store is sound");
    }
    let (_src, paths) = sources();
    let (code, out) = say(&dir, &[&paths[0]], None, &json!({ "text": "After." }));
    assert_eq!(code, 0, "{out}");
    let conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    let v: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, mc::schema::current_version());
    let rows: Vec<(String, Option<String>)> = conn
        .prepare("SELECT text, images FROM messages ORDER BY rowid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows[0], ("Before.".into(), None));
    assert_eq!(rows[1].0, "After.");
    assert!(rows[1].1.as_deref().unwrap().starts_with("[\""), "{rows:?}");
    assert_sound(&dir);
}

#[test]
fn the_column_takes_only_a_json_list_and_check_reads_the_names() {
    let (_tmp, dir) = store_with_item();
    assert_eq!(say(&dir, &[], None, &json!({ "text": "One." })).0, 0);
    let conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    for bad in ["'x'", "'{}'", "'\"a.png\"'", "'not json'"] {
        let r = conn.execute(&format!("UPDATE messages SET images = {bad}"), []);
        assert!(r.is_err(), "{bad} was stored");
    }
    let name = "0123456789abcdef0123456789abcdef.png";
    for (raw, want) in [
        ("[]".to_string(), "images is an empty list"),
        (
            r#"["../mc.db"]"#.to_string(),
            "images[0] is not a picture name",
        ),
        (
            format!(r#"["{name}","{name}"]"#),
            "images[1] is there twice",
        ),
        (
            format!(
                r#"["{name}","{0}","{0}","{0}","{0}"]"#,
                name.replace('0', "1")
            ),
            "images has 5, at most 4",
        ),
        ("[1]".to_string(), "images is not a list of names"),
    ] {
        conn.execute("UPDATE messages SET images = ?1", [&raw])
            .unwrap();
        let (code, out) = mc(&dir, &["check"]);
        assert_eq!(code, 1, "{raw}: {out}");
        assert!(out.to_string().contains(want), "{raw}: {out}");
    }
    conn.execute(
        "UPDATE messages SET images = ?1",
        [format!(r#"["{name}"]"#)],
    )
    .unwrap();
    assert_eq!(mc(&dir, &["check"]).0, 0);
}

// ---------------------------------------------------------------------------------------------
// The hub

/// A hub whose store has D-1 and a message from the agent in its thread carrying `PNG`. Returns the
/// hub and the picture's name.
async fn hub_with_picture(opts: Opts) -> (TestHub, String, tempfile::TempDir) {
    let (tmp, dir) = store_with_item();
    let (src, paths) = sources();
    let (code, out) = say(
        &dir,
        &[&paths[0]],
        None,
        &json!({ "itemId": "D-1", "text": "A chart." }),
    );
    assert_eq!(code, 0, "{out}");
    let name = out["message"]["images"][0].as_str().unwrap().to_string();
    (start_with(tmp, dir, opts).await, name, src)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_is_served_with_the_token_and_shown_in_the_thread() {
    let (hub, name, _src) = hub_with_picture(Opts {
        phone: Some(test_phone()),
        ..Opts::default()
    })
    .await;
    let (mac, _) = hub.pair().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let path = format!("/uploads/{name}");
    let r = hub.get(&path, Some(&mac)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.bytes, PNG);
    assert_eq!(r.header("content-type"), Some("image/png"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    let r = hub.phone_get(&path, Some(&phone)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.bytes, PNG);
    // Without a token, or with the other device's: refused as every data route is.
    assert_eq!(hub.get(&path, None).await.status, 401);
    assert_eq!(hub.phone_get(&path, None).await.status, 401);
    assert_eq!(hub.get(&path, Some(&phone)).await.status, 403);
    assert_eq!(hub.phone_get(&path, Some(&mac)).await.status, 403);
    // Only GET.
    let r = send(
        hub.port,
        Req::new("POST", &path, &hub.host())
            .header("Origin", &hub.origin())
            .header("Content-Type", "application/json")
            .token(&mac)
            .body("{}"),
    )
    .await;
    assert_eq!(r.status, 405, "{}", r.body);
    // The thread carries the names, on the Mac and the phone.
    for v in [
        hub.get("/items/D-1", Some(&mac)).await.json(),
        hub.phone_get("/items/D-1", Some(&phone)).await.json(),
    ] {
        let found = v.to_string().contains(&format!("\"images\":[\"{name}\"]"));
        assert!(found, "{v}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_name_is_400_and_no_such_picture_is_404() {
    let (hub, name, _src) = hub_with_picture(Opts::default()).await;
    let (token, _) = hub.pair().await;
    let up = hub.dir.join("uploads");
    // A file whose content is not the type its name says, a symlink to a picture, a folder
    // with a picture's name, and a temp file: none is served.
    let liar = "11111111111111111111111111111111.png";
    write(&up.join(liar), JPG);
    let link = "22222222222222222222222222222222.png";
    symlink(up.join(&name), up.join(link)).unwrap();
    let dirname = "33333333333333333333333333333333.png";
    fs::create_dir(up.join(dirname)).unwrap();
    write(&up.join(".up-0123456789abcdef"), PNG);
    let mut big = PNG.to_vec();
    big.resize(TEN_MB + 1, 0);
    let too_big = "44444444444444444444444444444444.png";
    write(&up.join(too_big), &big);
    for (path, want) in [
        (
            "/uploads/0123456789abcdef0123456789abcdef.png".to_string(),
            404,
        ),
        (format!("/uploads/{liar}"), 404),
        (format!("/uploads/{link}"), 404),
        (format!("/uploads/{dirname}"), 404),
        (format!("/uploads/{too_big}"), 404),
        ("/uploads/.up-0123456789abcdef".to_string(), 400),
        ("/uploads/../mc.db".to_string(), 400),
        ("/uploads/..%2Fmc.db".to_string(), 400),
        ("/uploads/%2E%2E%2Fmc.db".to_string(), 400),
        (format!("/uploads/{}", name.to_uppercase()), 400),
        (format!("/uploads/{}", name.replace(".png", ".svg")), 400),
        (format!("/uploads/x/{name}"), 400),
        (format!("/uploads/{name}/x"), 400),
        (format!("/uploads/{name}%00"), 400),
        ("/uploads/mc.db".to_string(), 400),
    ] {
        let r = hub.get(&path, Some(&token)).await;
        assert_eq!(r.status, want, "{path}: {}", r.body);
    }
    assert_eq!(
        hub.get(&format!("/uploads/{name}"), Some(&token))
            .await
            .status,
        200
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_answers_on_the_socket_as_on_the_port() {
    let (hub, name, _src) = hub_with_picture(Opts::default()).await;
    let sock = hub.sock();
    let r = send_unix(
        &sock,
        Req::new("GET", &format!("/uploads/{name}"), "localhost"),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.bytes, PNG);
    assert_eq!(r.header("content-type"), Some("image/png"));
    for (path, want) in [
        ("/uploads/0123456789abcdef0123456789abcdef.png", 404),
        ("/uploads/..%2Fmc.db", 400),
        ("/uploads/x.png", 400),
    ] {
        let r = send_unix(&sock, Req::new("GET", path, "localhost")).await;
        assert_eq!(r.status, want, "{path}: {}", r.body);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_picture_is_gone_on_start() {
    let (tmp, dir) = store_with_item();
    let (_src, paths) = sources();
    let mut names = Vec::new();
    for p in &paths[..2] {
        let (code, out) = say(&dir, &[p], None, &json!({ "text": "Here." }));
        assert_eq!(code, 0, "{out}");
        names.push(out["message"]["images"][0].as_str().unwrap().to_string());
    }
    let up = dir.join("uploads");
    let hour = Duration::from_secs(3600);
    age(&up.join(&names[0]), 7 * DAY + hour);
    age(&up.join(&names[1]), 7 * DAY - hour);
    // A temp file left two hours ago goes; one being written now stays; anything else stays.
    write(&up.join(".up-old"), PNG);
    age(&up.join(".up-old"), 2 * hour);
    write(&up.join(".up-new"), PNG);
    write(&up.join("notes.txt"), b"x");
    age(&up.join("notes.txt"), 30 * DAY);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let mut left = uploaded(&hub.dir);
    left.sort();
    let mut want = vec![".up-new".to_string(), names[1].clone(), "notes.txt".into()];
    want.sort();
    assert_eq!(left, want);
    assert_eq!(
        hub.get(&format!("/uploads/{}", names[0]), Some(&token))
            .await
            .status,
        404
    );
    assert_eq!(
        hub.get(&format!("/uploads/{}", names[1]), Some(&token))
            .await
            .status,
        200
    );
    // The message keeps its name: the page shows "picture expired".
    let v = hub.get("/general", Some(&token)).await.json();
    assert!(v.to_string().contains(&names[0]), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_expiring_while_the_hub_runs_goes_within_the_purge_interval() {
    let (hub, name, _src) = hub_with_picture(Opts {
        docs_purge: Duration::from_millis(200),
        ..Opts::default()
    })
    .await;
    let (token, _) = hub.pair().await;
    let path = format!("/uploads/{name}");
    assert_eq!(hub.get(&path, Some(&token)).await.status, 200);
    hub.advance(6 * DAY);
    hub.after_passes(Loop::DocsPurge, 2).await;
    assert_eq!(hub.get(&path, Some(&token)).await.status, 200);
    assert!(hub.dir.join("uploads").join(&name).exists());
    // Past its 7 days: not served at once, and removed by the timer.
    hub.advance(2 * DAY);
    assert_eq!(hub.get(&path, Some(&token)).await.status, 404);
    for _ in 0..50 {
        if !hub.dir.join("uploads").join(&name).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!hub.dir.join("uploads").join(&name).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_uploads_folder_that_is_a_symlink_is_not_followed() {
    let (tmp, dir) = store_with_item();
    let elsewhere = tempfile::tempdir().unwrap();
    // A fresh picture (it would be served from a real folder) and an old one (it would be
    // purged).
    let name = "0123456789abcdef0123456789abcdef.png";
    let old = "11111111111111111111111111111111.png";
    write(&elsewhere.path().join(name), PNG);
    write(&elsewhere.path().join(old), PNG);
    age(&elsewhere.path().join(old), 30 * DAY);
    symlink(elsewhere.path(), dir.join("uploads")).unwrap();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    assert_eq!(
        hub.get(&format!("/uploads/{name}"), Some(&token))
            .await
            .status,
        404
    );
    assert!(!uploads::is_live(
        &hub.dir,
        name,
        mc::clock::Timestamp::now()
    ));
    // Not purged through either.
    assert!(elsewhere.path().join(old).exists());
    assert_eq!(uploads::purge(&hub.dir, mc::clock::Timestamp::now()), 0);
}

// ---------------------------------------------------------------------------------------------
// The module, for POST /uploads to use

/// The store refuses a message whose pictures are not names `mc` makes, more than four, or one
/// twice, whoever writes it.
#[test]
fn a_message_with_bad_picture_names_is_refused() {
    let (_tmp, dir) = store_with_item();
    let n = |c: char| format!("{}.png", c.to_string().repeat(32));
    let mut store = mc::Store::open(&dir).unwrap();
    for (images, want) in [
        (
            vec!["../mc.db".to_string()],
            "images[0] is not a picture name",
        ),
        (
            vec![n('a'), "A.png".into()],
            "images[1] is not a picture name",
        ),
        (vec![n('a'), n('a')], "images[1] is there twice"),
        (
            vec![n('a'), n('b'), n('c'), n('d'), n('e')],
            "images has 5, at most 4",
        ),
    ] {
        let r = store.write(|tx, now| {
            mc::model::Message {
                id: "msg-x".into(),
                at: now,
                from: mc::model::MessageFrom::Agent,
                item_id: None,
                text: "Pictures.".into(),
                answers: None,
                relayed_from: None,
                event_id: None,
                images: images.clone(),
            }
            .insert(tx)
        });
        let e = r.expect_err(want);
        assert!(e.to_string().contains(want), "{e}");
    }
    let r = store.write(|tx, now| {
        mc::model::Message {
            id: "msg-y".into(),
            at: now,
            from: mc::model::MessageFrom::Agent,
            item_id: None,
            text: "Four.".into(),
            answers: None,
            relayed_from: None,
            event_id: None,
            images: vec![n('a'), n('b'), n('c'), n('d')],
        }
        .insert(tx)
    });
    assert!(r.is_ok(), "{r:?}");
}

#[test]
fn the_type_is_the_contents() {
    assert_eq!(uploads::check(PNG), Ok("png"));
    assert_eq!(uploads::check(JPG), Ok("jpg"));
    assert_eq!(uploads::check(b"GIF89a..."), Ok("gif"));
    assert_eq!(uploads::check(GIF), Ok("gif"));
    assert_eq!(uploads::check(WEBP), Ok("webp"));
    for bad in [
        &b"\x89PNG\r\n\x1a"[..],
        b"\xff\xd8",
        b"GIF88a",
        b"RIFF\x10\0\0\0WEBX",
        b"RIFF\x10\0\0\0WEB",
        b"<svg/>",
        b"%PDF-1.7",
    ] {
        assert_eq!(
            uploads::check(bad),
            Err(uploads::Refused::NotAPicture),
            "{bad:?}"
        );
    }
    assert_eq!(uploads::check(b""), Err(uploads::Refused::Empty));
    let mut big = PNG.to_vec();
    big.resize(TEN_MB + 1, 0);
    assert_eq!(uploads::check(&big), Err(uploads::Refused::TooBig));
    big.pop();
    assert_eq!(uploads::check(&big), Ok("png"));
}

#[test]
fn save_makes_random_private_names_and_get_reads_them_back() {
    let (_tmp, dir) = fresh();
    let a = uploads::save(&dir, PNG).unwrap();
    let b = uploads::save(&dir, PNG).unwrap();
    assert_ne!(a, b);
    for n in [&a, &b] {
        assert!(uploads::is_name(n) && n.ends_with(".png"), "{n}");
    }
    assert!(uploads::save(&dir, b"text").is_err());
    assert_eq!(uploaded(&dir).len(), 2, "no temp file left");
    let now = mc::clock::Timestamp::now();
    assert_eq!(
        uploads::get(&dir, &a, now),
        Some((PNG.to_vec(), "image/png"))
    );
    assert!(uploads::is_live(&dir, &a, now));
    let later = now.plus(time::Duration::days(8));
    assert_eq!(uploads::get(&dir, &a, later), None);
    assert!(!uploads::is_live(&dir, &a, later));
    assert_eq!(uploads::path(&dir, &a), dir.join("uploads").join(&a));
    // Sent 5 days after the upload: kept 7 days from the send.
    let db_time = fs::metadata(dir.join("mc.db")).unwrap().modified().unwrap();
    uploads::mark_sent(
        &dir,
        &[a.clone(), "../mc.db".into()],
        now.plus(time::Duration::days(5)),
    );
    assert_eq!(
        fs::metadata(dir.join("mc.db")).unwrap().modified().unwrap(),
        db_time,
        "only picture names are touched"
    );
    assert!(uploads::is_live(&dir, &a, later));
    assert!(!uploads::is_live(&dir, &b, later));
    assert_eq!(uploads::purge(&dir, later), 1);
    assert_eq!(uploaded(&dir), std::slice::from_ref(&a));
    assert_eq!(uploads::purge(&dir, now.plus(time::Duration::days(13))), 1);
    assert_eq!(uploaded(&dir), Vec::<String>::new());
}

#[test]
fn picture_names() {
    let ok = "0123456789abcdef0123456789abcdef";
    for ext in ["png", "jpg", "gif", "webp"] {
        assert!(uploads::is_name(&format!("{ok}.{ext}")));
        assert_eq!(
            uploads::content_type(&format!("{ok}.{ext}")),
            match ext {
                "jpg" => "image/jpeg",
                e => Box::leak(format!("image/{e}").into_boxed_str()),
            }
        );
    }
    for bad in [
        format!("{ok}.jpeg"),
        format!("{ok}.PNG"),
        format!("{ok}.svg"),
        format!("{ok}.png.png"),
        format!("{ok}png"),
        format!("{}.png", &ok[1..]),
        format!("{ok}0.png"),
        format!("{}.png", ok.to_uppercase()),
        format!("{}g.png", &ok[1..]),
        ".up-0123.png".into(),
        "".into(),
    ] {
        assert!(!uploads::is_name(&bad), "{bad}");
    }
}

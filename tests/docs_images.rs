//! Shared docs, slice 3 as built: the images copied with a doc (TDD section 8 "Docs",
//! "Images"), and a doc's life of 7 days after its last share ("How long a document stays").

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::hub::*;
use common::*;
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRpng-bytes";
const JPG: &[u8] = b"\xff\xd8\xff\xe0jpeg-bytes";
const GIF: &[u8] = b"GIF89agif-bytes";
const WEBP: &[u8] = b"RIFF\x10\0\0\0WEBPVP8 webp-bytes";

fn share(state: &Path, path: &Path) -> (i32, Value) {
    mc(state, &["doc", "share", path.to_str().unwrap()])
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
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

const DAY: Duration = Duration::from_secs(24 * 3600);

/// Every `<img src>` in rendered html, with its alt.
fn imgs(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in html.split("<img ").skip(1) {
        let src = part
            .split("src=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let alt = part
            .split("alt=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        out.push((src.to_string(), alt.to_string()));
    }
    out
}

/// A folder with a doc beside its images, and a file outside it.
fn doc_with_images() -> (tempfile::TempDir, PathBuf) {
    let top = tempfile::tempdir().unwrap();
    let folder = top.path().join("write-up");
    write(&top.path().join("outside.png"), PNG);
    write(&folder.join("img/a.png"), PNG);
    write(&folder.join("b.jpg"), JPG);
    write(&folder.join("deep/er/c.gif"), GIF);
    write(&folder.join("d.webp"), WEBP);
    write(
        &folder.join("e.svg"),
        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>",
    );
    write(
        &folder.join("fake.png"),
        b"<html><script>alert(1)</script></html>",
    );
    write(
        &folder.join("big.png"),
        &[PNG, &vec![0u8; 5 * 1024 * 1024]].concat(),
    );
    write(&folder.join(".hidden.png"), PNG);
    symlink(top.path().join("outside.png"), folder.join("link.png")).unwrap();
    let md = "# Pictures\n\n\
        ![A png](img/a.png)\n\n\
        ![A jpg](./b.jpg)\n\n\
        ![A gif](deep/er/c.gif)\n\n\
        ![A webp](d.webp)\n\n\
        ![An svg](e.svg)\n\n\
        ![Remote](https://github.com/acme/app/raw/main/x.png)\n\n\
        ![Plain http](http://example.com/x.png)\n\n\
        ![Data](data:image/png;base64,iVBORw0KGgo=)\n\n\
        ![Up](../outside.png)\n\n\
        ![Up inside](img/../img/a.png)\n\n\
        ![Absolute](/tmp/outside.png)\n\n\
        ![Home](~/outside.png)\n\n\
        ![Symlink out](link.png)\n\n\
        ![Fake](fake.png)\n\n\
        ![Big](big.png)\n\n\
        ![Hidden](.hidden.png)\n\n\
        ![Missing](nope.png)\n\n\
        ![Again](img/a.png)\n";
    write(&folder.join("pics.md"), md.as_bytes());
    let doc = folder.join("pics.md");
    (top, doc)
}

#[tokio::test]
async fn local_images_are_copied_and_shown_the_rest_show_their_alt() {
    let (tmp, dir) = fresh();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let (_src, doc) = doc_with_images();
    let (code, out) = share(&hub.dir, &doc);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["images"], 4, "{out}");
    let skipped: Vec<(String, String)> = out["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["image"].as_str().unwrap().into(),
                s["reason"].as_str().unwrap().into(),
            )
        })
        .collect();
    let reason = |img: &str| {
        skipped
            .iter()
            .find(|(i, _)| i == img)
            .unwrap_or_else(|| panic!("{img} not skipped: {skipped:?}"))
            .1
            .clone()
    };
    assert!(reason("e.svg").contains("SVG"));
    assert!(reason("https://github.com/acme/app/raw/main/x.png").contains("URL"));
    assert!(reason("http://example.com/x.png").contains("URL"));
    assert!(reason("data:image/png;base64,iVBORw0KGgo=").contains("URL"));
    assert!(reason("../outside.png").contains(".."));
    assert!(reason("img/../img/a.png").contains(".."));
    assert!(reason("/tmp/outside.png").contains("absolute"));
    assert!(reason("~/outside.png").contains("absolute"));
    assert!(reason("link.png").contains("outside"));
    assert!(reason("fake.png").contains("not the type"));
    assert!(reason("big.png").contains("over 5 MB"));
    assert!(reason(".hidden.png").contains("hidden"));
    assert!(reason("nope.png").contains("not found"));
    assert_eq!(skipped.len(), 13, "{skipped:?}");
    // On disk: the four copies and the manifest in the text's stamp folder, private, and
    // nothing else.
    let st = mc::docs::text_stamp(&fs::read_to_string(&doc).unwrap());
    let root = hub.dir.join("docs/pics.md.img");
    let names = |d: &Path| {
        let mut v: Vec<String> = fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(&root), std::slice::from_ref(&st));
    let img_dir = root.join(&st);
    assert_eq!(
        names(&img_dir),
        ["0.png", "1.jpg", "2.gif", "3.webp", "manifest.json"]
    );
    use std::os::unix::fs::PermissionsExt;
    for d in [&root, &img_dir] {
        assert_eq!(fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert_eq!(
        fs::metadata(img_dir.join("0.png"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // Rendered: the copies as <img>, under this doc's route and its text's stamp; every other
    // image its alt.
    let r = hub.get("/docs/pics.md", Some(&token)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let html = r.json()["html"].as_str().unwrap().to_string();
    let src = |f: &str| format!("/docs/pics.md/img/{st}-{f}");
    assert_eq!(
        imgs(&html),
        [
            (src("0.png"), "A png".to_string()),
            (src("1.jpg"), "A jpg".into()),
            (src("2.gif"), "A gif".into()),
            (src("3.webp"), "A webp".into()),
            (src("0.png"), "Again".into()),
        ]
    );
    for alt in [
        "An svg",
        "Remote",
        "Plain http",
        "Data",
        "Up",
        "Up inside",
        "Absolute",
        "Home",
        "Symlink out",
        "Fake",
        "Big",
        "Hidden",
        "Missing",
    ] {
        assert!(html.contains(&format!("[{alt}]")), "{alt}: {html}");
    }
    assert!(!html.contains("outside.png\""), "{html}");
    assert!(!html.contains("<svg"), "{html}");

    // Served under the doc's route, with the auth of every data route and its type.
    for (file, bytes, ctype) in [
        ("0.png", PNG, "image/png"),
        ("1.jpg", JPG, "image/jpeg"),
        ("2.gif", GIF, "image/gif"),
        ("3.webp", WEBP, "image/webp"),
    ] {
        let r = hub.get(&src(file), Some(&token)).await;
        assert_eq!(r.status, 200, "{file}: {}", r.body);
        assert_eq!(r.bytes, bytes, "{file}");
        assert_eq!(r.header("content-type"), Some(ctype));
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        let r = hub.get(&src(file), None).await;
        assert_eq!(r.status, 401, "{file} without a token");
    }
    // Only a stamp and a copy's name, under a doc's name, raw: anything else is 400 before the
    // disk.
    for path in [
        "/docs/pics.md/img/0.png".to_string(),
        src("manifest.json"),
        format!("/docs/pics.md/img/{st}/0.png"),
        format!("/docs/pics.md/img/{}-0.png", st.to_uppercase()),
        format!("/docs/pics.md/img/{}-0.png", &st[1..]),
        src("0.svg"),
        src("a.png"),
        src("0.PNG"),
        "/docs/pics.md/img/../pics.md".into(),
        "/docs/pics.md/img/%2e%2e%2fpics.md".into(),
        format!("{}/x", src("0.png")),
        "/docs/pics.md/img/".into(),
        format!("/docs/pics.md.img/{st}-0.png"),
        format!("/docs/../pics.md/img/{st}-0.png"),
        format!("/docs/%2e%2e/img/{st}-0.png"),
        format!("/docs/pics.md/{st}-0.png"),
        format!("/docs/pics.md/img/sub/{st}-0.png"),
    ] {
        let r = hub.get(&path, Some(&token)).await;
        assert_eq!(r.status, 400, "{path}: {}", r.body);
    }
    // A copy the manifest does not name, another stamp, or no such doc: 404.
    write(&img_dir.join("9.png"), PNG);
    for path in [
        src("9.png"),
        src("7.png"),
        "/docs/pics.md/img/0000000000000000-0.png".to_string(),
        format!("/docs/other.md/img/{st}-0.png"),
    ] {
        assert_eq!(hub.get(&path, Some(&token)).await.status, 404, "{path}");
    }
    // A copy whose bytes changed on disk to another type is not served.
    let png = fs::read(img_dir.join("0.png")).unwrap();
    write(&img_dir.join("0.png"), JPG);
    assert_eq!(hub.get(&src("0.png"), Some(&token)).await.status, 404);
    write(&img_dir.join("0.png"), &png);
    // A copy swapped for a symlink out of the folder is not served.
    fs::remove_file(img_dir.join("1.jpg")).unwrap();
    symlink(hub.dir.join("mc.db"), img_dir.join("1.jpg")).unwrap();
    assert_eq!(hub.get(&src("1.jpg"), Some(&token)).await.status, 404);
    // A stamp folder that is a symlink is not followed.
    fs::rename(&img_dir, hub.dir.join("elsewhere")).unwrap();
    symlink(hub.dir.join("elsewhere"), &img_dir).unwrap();
    assert_eq!(hub.get(&src("0.png"), Some(&token)).await.status, 404);
    let r = hub.get("/docs/pics.md", Some(&token)).await;
    assert!(
        imgs(r.json()["html"].as_str().unwrap()).is_empty(),
        "no manifest read through a symlink"
    );
    // Nor an image folder that is one.
    fs::remove_file(&img_dir).unwrap();
    fs::rename(hub.dir.join("elsewhere"), &img_dir).unwrap();
    assert_eq!(hub.get(&src("0.png"), Some(&token)).await.status, 200);
    fs::rename(&root, hub.dir.join("elsewhere2")).unwrap();
    symlink(hub.dir.join("elsewhere2"), &root).unwrap();
    assert_eq!(hub.get(&src("0.png"), Some(&token)).await.status, 404);
}

#[test]
fn a_doc_carries_at_most_20_mb_of_images_and_resharing_replaces_them() {
    let (_tmp, state) = tmp_state();
    assert_eq!(mc(&state, &["init"]).0, 0);
    let src = tempfile::tempdir().unwrap();
    let chunk = [PNG, &vec![7u8; 4 * 1024 * 1024 + 512 * 1024]].concat();
    let mut md = String::from("# Big\n\n");
    for i in 0..5 {
        write(&src.path().join(format!("{i}.png")), &chunk);
        md.push_str(&format!("![{i}]({i}.png)\n\n"));
    }
    write(&src.path().join("big.md"), md.as_bytes());
    let (code, out) = share(&state, &src.path().join("big.md"));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["images"], 4, "{out}");
    assert_eq!(
        out["skipped"],
        json!([{ "image": "4.png", "reason": "over 20 MB of images for the doc" }])
    );
    // Shared again without images: the old copies go.
    write(&src.path().join("big.md"), b"# Big\n\nNo pictures now.\n");
    let (code, out) = share(&state, &src.path().join("big.md"));
    assert_eq!(
        (code, out["replaced"].clone(), out["images"].clone()),
        (0, json!(true), json!(0))
    );
    assert!(!state.join("docs/big.md.img").exists());
    let left: Vec<String> = fs::read_dir(state.join("docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["big.md"], "no temp or old folders left");
}

#[tokio::test]
async fn an_expired_doc_is_gone_on_start_and_its_files_with_it() {
    let (tmp, dir) = fresh();
    let (_src, doc) = doc_with_images();
    assert_eq!(share(&dir, &doc).0, 0);
    let src2 = tempfile::tempdir().unwrap();
    write(&src2.path().join("fresh.md"), b"# Fresh\n");
    assert_eq!(share(&dir, &src2.path().join("fresh.md")).0, 0);
    // pics.md last shared 7 days and an hour ago; fresh.md 6 days and 23 hours ago. Leftovers
    // of a share that died two hours ago, and image folders with no doc.
    let hour = Duration::from_secs(3600);
    age(&dir.join("docs/pics.md"), 7 * DAY + hour);
    age(&dir.join("docs/fresh.md"), 7 * DAY - hour);
    fs::create_dir(dir.join("docs/gone.md.img")).unwrap();
    write(&dir.join("docs/.share-1.tmp"), b"x");
    age(&dir.join("docs/.share-1.tmp"), Duration::from_secs(7200));
    write(&dir.join("docs/.share-2.tmp"), b"x"); // a share running now: kept
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let mut left: Vec<String> = fs::read_dir(hub.dir.join("docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, [".share-2.tmp", "fresh.md"]);
    assert_eq!(hub.get("/docs/pics.md", Some(&token)).await.status, 404);
    let st = mc::docs::text_stamp(&fs::read_to_string(&doc).unwrap());
    assert_eq!(
        hub.get(&format!("/docs/pics.md/img/{st}-0.png"), Some(&token))
            .await
            .status,
        404
    );
    let list = hub.get("/docs", Some(&token)).await.json();
    assert_eq!(list["docs"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["docs"][0]["name"], "fresh.md");
    // Its expiry: 7 days after the share, so about an hour from now.
    let exp: mc::clock::Timestamp =
        serde_json::from_value(list["docs"][0]["expiresAt"].clone()).unwrap();
    let left = exp.datetime() - mc::clock::Timestamp::now().datetime();
    assert!(
        left > time::Duration::minutes(55) && left < time::Duration::minutes(65),
        "{left}"
    );
}

#[tokio::test]
async fn a_doc_expiring_while_the_hub_runs_goes_within_the_purge_interval() {
    let (tmp, dir) = fresh();
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("a.png"), PNG);
    write(&src.path().join("soon.md"), b"# Soon\n\n![a](a.png)\n");
    assert_eq!(share(&dir, &src.path().join("soon.md")).0, 0);
    let hub = start_with(
        tmp,
        dir,
        Opts {
            docs_purge: Duration::from_millis(200),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    let img = format!(
        "/docs/soon.md/img/{}-0.png",
        mc::docs::text_stamp("# Soon\n\n![a](a.png)\n")
    );
    assert_eq!(hub.get("/docs/soon.md", Some(&token)).await.status, 200);
    assert_eq!(hub.get(&img, Some(&token)).await.status, 200);
    // A day later than its 7: no longer served at once, and removed by the timer.
    hub.advance(8 * DAY);
    assert_eq!(hub.get("/docs/soon.md", Some(&token)).await.status, 404);
    assert_eq!(hub.get(&img, Some(&token)).await.status, 404);
    for _ in 0..50 {
        if !hub.dir.join("docs/soon.md").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!hub.dir.join("docs/soon.md").exists());
    assert!(!hub.dir.join("docs/soon.md.img").exists());
}

#[tokio::test]
async fn sharing_again_renews_the_7_days() {
    let (tmp, dir) = fresh();
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("plan.md"), b"# Plan\n");
    assert_eq!(share(&dir, &src.path().join("plan.md")).0, 0);
    // Shared 6 days and 23 hours ago, then shared again: 7 days from now.
    age(
        &dir.join("docs/plan.md"),
        7 * DAY - Duration::from_secs(3600),
    );
    let (code, out) = share(&dir, &src.path().join("plan.md"));
    assert_eq!(code, 0, "{out}");
    let exp: mc::clock::Timestamp = serde_json::from_value(out["expiresAt"].clone()).unwrap();
    let left = exp.datetime() - mc::clock::Timestamp::now().datetime();
    assert!(
        left > time::Duration::days(7) - time::Duration::minutes(1),
        "{left}"
    );
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    // Two days on, past the first share's 7 days: still there.
    hub.advance(2 * DAY);
    assert_eq!(hub.get("/docs/plan.md", Some(&token)).await.status, 200);
    // Past the renewed 7: gone.
    hub.advance(6 * DAY);
    assert_eq!(hub.get("/docs/plan.md", Some(&token)).await.status, 404);
    assert_eq!(
        hub.get("/docs", Some(&token)).await.json(),
        json!({ "docs": [] })
    );
}

/// Every entry in a folder, sorted.
fn listing(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

/// A re-share's images sit under the new text's stamp: the old text's URLs never load the new
/// images, and once the new text is in, the old folder goes.
#[tokio::test]
async fn a_reshare_never_pairs_old_text_with_new_images() {
    let (tmp, dir) = fresh();
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("chart.png"), PNG);
    let old = "# Plan\n\nOld caption.\n\n![chart](chart.png)\n";
    write(&src.path().join("plan.md"), old.as_bytes());
    assert_eq!(share(&dir, &src.path().join("plan.md")).0, 0);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let old_url = format!("/docs/plan.md/img/{}-0.png", mc::docs::text_stamp(old));
    assert_eq!(hub.get(&old_url, Some(&token)).await.bytes, PNG);
    // New text, new chart.
    let new_png = [PNG, b"-new"].concat();
    write(&src.path().join("chart.png"), &new_png);
    let new = "# Plan\n\nNew caption.\n\n![chart](chart.png)\n";
    write(&src.path().join("plan.md"), new.as_bytes());
    assert_eq!(share(&hub.dir, &src.path().join("plan.md")).0, 0);
    let st = mc::docs::text_stamp(new);
    let html = hub.get("/docs/plan.md", Some(&token)).await.json()["html"]
        .as_str()
        .unwrap()
        .to_string();
    let new_url = format!("/docs/plan.md/img/{st}-0.png");
    assert_eq!(imgs(&html), [(new_url.clone(), "chart".to_string())]);
    assert_eq!(hub.get(&new_url, Some(&token)).await.bytes, new_png);
    // A page still holding the old text asks for the old image: not the new one, nothing.
    assert_eq!(hub.get(&old_url, Some(&token)).await.status, 404);
    assert_eq!(listing(&hub.dir.join("docs/plan.md.img")), [st]);
    assert_eq!(listing(&hub.dir.join("docs")), ["plan.md", "plan.md.img"]);
}

/// A re-share whose last step fails changes nothing: the old images are as they were, nothing
/// new is left behind. Here the doc's place is taken by a folder, so the text cannot go in.
#[test]
fn a_failed_reshare_leaves_the_old_images_as_they_were() {
    let (_tmp, state) = tmp_state();
    assert_eq!(mc(&state, &["init"]).0, 0);
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("chart.png"), PNG);
    let text = "# Plan\n\n![chart](chart.png)\n";
    write(&src.path().join("plan.md"), text.as_bytes());
    assert_eq!(share(&state, &src.path().join("plan.md")).0, 0);
    let st = mc::docs::text_stamp(text);
    let copy = state.join(format!("docs/plan.md.img/{st}/0.png"));
    assert_eq!(fs::read(&copy).unwrap(), PNG);
    // The doc's file becomes a folder (with something in it): the final rename must fail.
    let doc = state.join("docs/plan.md");
    fs::remove_file(&doc).unwrap();
    write(&doc.join("x"), b"x");
    let new_png = [PNG, b"-new"].concat();
    write(&src.path().join("chart.png"), &new_png);
    // The same text (its folder would be replaced), then a new text (a new folder).
    for t in [text, "# Plan v2\n\n![chart](chart.png)\n"] {
        write(&src.path().join("plan.md"), t.as_bytes());
        let (code, out) = share(&state, &src.path().join("plan.md"));
        assert_ne!(code, 0, "{out}");
        assert_eq!(
            listing(&state.join("docs/plan.md.img")),
            std::slice::from_ref(&st),
            "{t}"
        );
        assert_eq!(fs::read(&copy).unwrap(), PNG, "{t}: the old copy is back");
        assert_eq!(
            listing(&state.join("docs")),
            ["plan.md", "plan.md.img"],
            "{t}: no temp left"
        );
    }
}

/// `docs/` as a symlink (to a folder of notes, say) is never read through or purged through.
#[tokio::test]
async fn a_docs_folder_that_is_a_symlink_is_not_followed() {
    let (tmp, dir) = fresh();
    let notes = tempfile::tempdir().unwrap();
    write(&notes.path().join("private.md"), b"# Private\n");
    write(&notes.path().join("old.md"), b"# Old\n");
    age(&notes.path().join("old.md"), 30 * DAY);
    fs::create_dir(notes.path().join("old.md.img")).unwrap();
    let _ = fs::remove_dir_all(dir.join("docs"));
    symlink(notes.path(), dir.join("docs")).unwrap();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    assert_eq!(
        hub.get("/docs", Some(&token)).await.json(),
        json!({ "docs": [] })
    );
    assert_eq!(hub.get("/docs/private.md", Some(&token)).await.status, 404);
    assert_eq!(
        hub.get("/state", Some(&token)).await.json()["docs"]["count"],
        0
    );
    assert_eq!(mc::docs::purge(&hub.dir, mc::clock::Timestamp::now()), 0);
    assert_eq!(
        listing(notes.path()),
        ["old.md", "old.md.img", "private.md"],
        "nothing removed through the link"
    );
    assert!(!mc::docs::remove_images_unless_live(
        &hub.dir,
        "old.md",
        mc::clock::Timestamp::now()
    ));
    assert!(notes.path().join("old.md.img").exists());
}

/// Purge looks at the doc again just before it removes an image folder: one renewed by a share
/// after purge listed the folder keeps its images.
#[test]
fn purge_keeps_the_images_of_a_doc_live_again() {
    let (_tmp, state) = tmp_state();
    assert_eq!(mc(&state, &["init"]).0, 0);
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("a.png"), PNG);
    write(&src.path().join("plan.md"), b"# Plan\n\n![a](a.png)\n");
    assert_eq!(share(&state, &src.path().join("plan.md")).0, 0);
    let now = mc::clock::Timestamp::now();
    let img = state.join("docs/plan.md.img");
    // Live: kept.
    assert!(!mc::docs::remove_images_unless_live(&state, "plan.md", now));
    assert!(img.exists());
    // Expired: removed.
    age(&state.join("docs/plan.md"), 8 * DAY);
    assert!(mc::docs::remove_images_unless_live(&state, "plan.md", now));
    assert!(!img.exists());
    // Gone: removed (an orphan folder).
    assert_eq!(share(&state, &src.path().join("plan.md")).0, 0);
    fs::remove_file(state.join("docs/plan.md")).unwrap();
    assert!(mc::docs::remove_images_unless_live(&state, "plan.md", now));
    assert!(!img.exists());
}

/// The manifest's own limit (256 KB, what the hub reads) holds at share time: the images that
/// would pass it are skipped and said so, and every image copied is one the hub shows.
#[tokio::test]
async fn a_doc_never_lists_more_images_than_the_hub_reads() {
    let (tmp, dir) = fresh();
    let src = tempfile::tempdir().unwrap();
    let sub = "d".repeat(200);
    let mut md = String::from("# Icons\n\n");
    for i in 0..1000 {
        let p = format!("{sub}/icon-{i:04}-{}.png", "x".repeat(90));
        write(&src.path().join(&p), PNG);
        md.push_str(&format!("![i{i}]({p})\n"));
    }
    write(&src.path().join("icons.md"), md.as_bytes());
    let (code, out) = share(&dir, &src.path().join("icons.md"));
    assert_eq!(code, 0, "{out}");
    let copied = out["images"].as_u64().unwrap() as usize;
    let skipped = out["skipped"].as_array().unwrap();
    assert!(copied > 500 && copied < 1000, "{copied}");
    assert_eq!(copied + skipped.len(), 1000);
    assert!(
        skipped
            .iter()
            .all(|s| s["reason"].as_str().unwrap().contains("too many images")),
        "{skipped:?}"
    );
    let st = mc::docs::text_stamp(&md);
    let manifest = fs::metadata(dir.join(format!("docs/icons.md.img/{st}/manifest.json"))).unwrap();
    assert!(manifest.len() <= 256 * 1024, "{}", manifest.len());
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let html = hub.get("/docs/icons.md", Some(&token)).await.json()["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(imgs(&html).len(), copied, "every copy is shown");
}

/// Relative paths are percent-decoded (a path with spaces, as Markdown usually writes it);
/// the checks run on the decoded path.
#[test]
fn image_paths_are_percent_decoded_before_the_checks() {
    let (_tmp, state) = tmp_state();
    assert_eq!(mc(&state, &["init"]).0, 0);
    let top = tempfile::tempdir().unwrap();
    let folder = top.path().join("doc");
    write(&folder.join("Screenshot 2026-12-04 at 10.00.png"), PNG);
    write(&top.path().join("outside.png"), PNG);
    write(
        &folder.join("s.md"),
        b"# Shots\n\n![shot](Screenshot%202026-12-04%20at%2010.00.png)\n\n\
          ![up](%2e%2e/outside.png)\n\n![up2](%2E%2E%2Foutside.png)\n\n\
          ![abs](%2Ftmp%2Fx.png)\n\n![bad](%zz.png)\n\n![url](https%3A//github.com/x.png)\n",
    );
    let (code, out) = share(&state, &folder.join("s.md"));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["images"], 1, "{out}");
    let reasons: Vec<(String, String)> = out["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["image"].as_str().unwrap().to_string(),
                s["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let why = |img: &str| reasons.iter().find(|(i, _)| i == img).unwrap().1.clone();
    assert!(why("%2e%2e/outside.png").contains(".."), "{reasons:?}");
    assert!(why("%2E%2E%2Foutside.png").contains(".."), "{reasons:?}");
    assert!(why("%2Ftmp%2Fx.png").contains("absolute"), "{reasons:?}");
    assert!(why("%zz.png").contains("plain"), "{reasons:?}");
    assert!(
        why("https%3A//github.com/x.png").contains("URL"),
        "{reasons:?}"
    );
    assert_eq!(reasons.len(), 5);
}

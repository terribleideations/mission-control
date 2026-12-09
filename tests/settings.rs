//! The settings file through the `mc` binary: defaults with no file, `mc config`, the
//! environment over the file, a mistake stopping every command, and the link hosts.

mod common;

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// Runs `mc` (in this process) with an empty environment but `HOME` and `env`, `stdin` as its
/// input.
fn mc_clean(home: &Path, env: &[(&str, &str)], args: &[&str], stdin: &str) -> (i32, Value) {
    let vars = std::iter::once(("HOME", home.to_str().unwrap()))
        .chain(env.iter().copied())
        .map(|(k, v)| (k.to_string(), v.to_string()));
    let env = mc::cli::Env::new(
        vars,
        std::env::current_dir().unwrap(),
        mc::clock::Zone::Fixed(time::UtcOffset::UTC),
    );
    let argv = std::iter::once("mc")
        .chain(args.iter().copied())
        .map(String::from);
    let out = mc::cli::run(argv, &env, stdin.as_bytes());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let json = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("mc {args:?} printed non-JSON ({e}): {stdout:?}"));
    (out.code, json)
}

/// [`mc_clean`] through the built binary: how the settings reach a real process.
fn mc_clean_bin(home: &Path, env: &[(&str, &str)], args: &[&str], stdin: &str) -> (i32, Value) {
    use std::io::Write;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mc"));
    cmd.env_clear().env("HOME", home).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run mc");
    match child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        r => r.unwrap(),
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let json = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("mc {args:?} printed non-JSON ({e}): {stdout:?}"));
    (out.status.code().unwrap(), json)
}

fn write_config(home: &Path, text: &str) -> std::path::PathBuf {
    let path = home.join(".config/mission-control/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn with_no_file_the_store_is_at_the_new_default_and_mc_config_says_so() {
    let home = tempfile::tempdir().unwrap();
    let (code, out) = mc_clean(home.path(), &[], &["config"], "");
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["file"], Value::Null);
    let s = &out["settings"];
    let state = home.path().join(".local/share/mission-control");
    assert_eq!(s["state_dir"]["value"], json!(state.display().to_string()));
    assert_eq!(s["agent_name"]["value"], "Chief of Staff");
    assert_eq!(s["session"]["value"], "chief-of-staff");
    for f in mc::config::FIELDS {
        assert_eq!(s[f]["source"], "default", "{f}: {out}");
    }
    // `mc init` makes the store there, and `mc status` reads it.
    let (code, out) = mc_clean(home.path(), &[], &["init"], "");
    assert_eq!(code, 0, "{out}");
    assert!(state.join("mc.db").exists());
    let (code, out) = mc_clean(home.path(), &[], &["status", "--port", "1"], "");
    assert_eq!(code, 0, "{out}");
    // Nothing is made at the old path.
    assert!(!home.path().join("Development").exists());
}

#[test]
fn mc_config_shows_the_file_and_the_environment_over_it() {
    let home = tempfile::tempdir().unwrap();
    let file = write_config(
        home.path(),
        "agent_name = \"Ada\"\nsession = \"ada\"\nport = 9000\n\
         state_dir = \"~/work-state\"\n",
    );
    let (code, out) = mc_clean_bin(home.path(), &[("MC_PORT", "9100")], &["config"], "");
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["file"], json!(file.display().to_string()));
    let s = &out["settings"];
    assert_eq!(s["agent_name"], json!({ "value": "Ada", "source": "file" }));
    assert_eq!(s["session"], json!({ "value": "ada", "source": "file" }));
    assert_eq!(s["port"], json!({ "value": 9100, "source": "env" }));
    assert_eq!(
        s["state_dir"],
        json!({ "value": home.path().join("work-state").display().to_string(), "source": "file" })
    );
    assert_eq!(s["app_name"]["source"], "default");
    // MC_CONFIG names another file; `none` reads none.
    let other = home.path().join("other.toml");
    std::fs::write(&other, "agent_name = \"Other\"\n").unwrap();
    let (_, out) = mc_clean_bin(
        home.path(),
        &[("MC_CONFIG", other.to_str().unwrap())],
        &["config"],
        "",
    );
    assert_eq!(out["settings"]["agent_name"]["value"], "Other");
    let (_, out) = mc_clean_bin(home.path(), &[("MC_CONFIG", "none")], &["config"], "");
    assert_eq!(out["file"], Value::Null);
    assert_eq!(out["settings"]["agent_name"]["value"], "Chief of Staff");
}

#[test]
fn a_settings_file_with_a_mistake_stops_mc_and_the_hub() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join("state");
    let state_s = state.display().to_string();
    let (code, _) = mc_clean(home.path(), &[("MC_STATE_DIR", &state_s)], &["init"], "");
    assert_eq!(code, 0);
    let file = write_config(home.path(), "agent_name = \"Ada\"\nsesion = \"ada\"\n");
    let want = format!("{}:2: ", file.display());
    for args in [
        &["serve", "--port", "1"][..],
        &["status"][..],
        &["config"][..],
        &["snapshot"][..],
    ] {
        let (code, out) = mc_clean_bin(home.path(), &[("MC_STATE_DIR", &state_s)], args, "");
        assert_eq!(code, 1, "{args:?}: {out}");
        let e = out["error"].as_str().unwrap();
        assert!(
            e.starts_with(&want) && e.contains("sesion"),
            "{args:?}: {e}"
        );
    }
    // Help still works, to find out what is wrong.
    let out = Command::new(env!("CARGO_BIN_EXE_mc"))
        .env_clear()
        .env("HOME", home.path())
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn the_link_hosts_come_from_the_settings() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join("state");
    let state_s = state.display().to_string();
    let env = [("MC_STATE_DIR", state_s.as_str())];
    assert_eq!(mc_clean(home.path(), &env, &["init"], "").0, 0);
    write_config(home.path(), "link_hosts = [\"example.org\"]\n");
    let with = |url: &str| {
        let mut b = common::add_body("do", "A link");
        b["links"] = json!([{ "label": "Doc", "url": url }]);
        mc_clean(home.path(), &env, &["item", "add"], &b.to_string())
    };
    let (code, out) = with("https://docs.example.org/a");
    assert_eq!(code, 0, "{out}");
    let (code, out) = with("https://github.com/acme/app/pull/812");
    assert_eq!(code, 2, "{out}");
    let e = out["error"].as_str().unwrap();
    assert!(
        e.contains("allowed: example.org and their subdomains"),
        "{e}"
    );
}

/// A PNG header of the given size, and some bytes after it.
fn fake_png(path: &Path, side: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    b.extend_from_slice(&side.to_be_bytes());
    b.extend_from_slice(&side.to_be_bytes());
    b.extend_from_slice(b"\x08\x06\0\0\0rest of the picture");
    std::fs::write(path, &b).unwrap();
    b
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_uses_the_names_the_pictures_and_the_accent() {
    use common::hub::*;
    let (tmp, dir) = common::fresh();
    let face = tmp.path().join("face.png");
    let icon = tmp.path().join("icon.png");
    let (face_bytes, icon_bytes) = (fake_png(&face, 32), fake_png(&icon, 512));
    let mut s = mc::config::Settings::builtin(dir.clone());
    s.agent_name = "Ada".into();
    s.app_name = "Work Control".into();
    s.face = Some(face);
    s.face_size = Some(32);
    s.icon = Some(icon);
    s.accent = mc::config::Rgb::parse("#b79bff").unwrap();
    s.link_hosts = vec!["example.org".into()];
    let hub = start_with(
        tmp,
        dir,
        Opts {
            settings: Some(s),
            ..Opts::default()
        },
    )
    .await;
    let index = hub.get("/", None).await.body;
    assert!(index.contains("<title>Work Control</title>"), "{index}");
    assert!(
        index.contains("<span class=\"brand\">Work Control</span>"),
        "{index}"
    );
    assert!(index.contains("Ada: unknown"), "{index}");
    assert!(
        index.contains("<meta name=\"mc-agent-name\" content=\"Ada\">"),
        "{index}"
    );
    assert!(
        index.contains("<meta name=\"mc-link-hosts\" content=\"example.org\">"),
        "{index}"
    );
    let m = hub.get("/manifest.webmanifest", None).await.json();
    assert_eq!(m["name"], "Work Control");
    assert_eq!(m["short_name"], "Work Control");
    let purposes: Vec<&str> = m["icons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["purpose"].as_str().unwrap())
        .collect();
    assert_eq!(
        purposes,
        ["any", "any"],
        "no maskable icon without icon_maskable"
    );
    assert_eq!(
        hub.get("/img/icon-maskable-512.png", None).await.status,
        404
    );
    let bytes = |r: &Resp| r.bytes.clone();
    let r = hub.get("/img/avatar", None).await;
    assert_eq!(r.header("content-type"), Some("image/png"));
    assert_eq!(bytes(&r), face_bytes, "the face is the avatar");
    for p in ["/img/icon-192.png", "/img/icon-512.png", "/img/empty"] {
        let r = hub.get(p, None).await;
        assert_eq!(r.header("content-type"), Some("image/png"), "{p}");
        assert_eq!(bytes(&r), icon_bytes, "{p}: the icon");
    }
    let css = hub.get("/theme.css", None).await.body;
    assert!(
        css.contains("--accent: #b79bff;") && css.contains("--focus: #b79bff;"),
        "{css}"
    );
    assert!(
        css.contains("--accent-tint: #262d41;") && css.contains("--on-accent: #08161a;"),
        "{css}"
    );
}

/// The example files are settings files `mc` takes: the reference one (all commented out) gives
/// the defaults, and the work copy's gives its agent and the paths of its pictures, once there
/// are pictures there.
#[test]
fn the_example_settings_files_are_read() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let home = tempfile::tempdir().unwrap();
    let reference = repo.join("examples/config.toml");
    let (code, out) = mc_clean(
        home.path(),
        &[("MC_CONFIG", reference.to_str().unwrap())],
        &["config"],
        "",
    );
    assert_eq!(code, 0, "{out}");
    for f in mc::config::FIELDS {
        assert_eq!(out["settings"][f]["source"], "default", "{f}: {out}");
    }
    // Every commented-out field, uncommented, is the default too (bar the pictures and the
    // sound, which the copy has not got): the file shows the real defaults.
    let text = std::fs::read_to_string(&reference).unwrap();
    let mut fields = String::new();
    for line in text.lines() {
        if let Some(l) = line.strip_prefix("# ")
            && l.split_once(" = ").is_some_and(|(k, _)| {
                mc::config::FIELDS.contains(&k)
                    && !["face", "icon", "icon_maskable", "message_sound"].contains(&k)
            })
        {
            fields.push_str(l);
            fields.push('\n');
        }
    }
    let both = fields.contains("phone_host") && fields.contains("tailscale_login");
    let uncommented = home.path().join("uncommented.toml");
    std::fs::write(&uncommented, &fields).unwrap();
    let (code, all) = mc_clean(
        home.path(),
        &[("MC_CONFIG", uncommented.to_str().unwrap())],
        &["config"],
        "",
    );
    assert_eq!(code, 0, "{fields}\n{all}");
    for f in mc::config::FIELDS {
        if [
            "face",
            "icon",
            "icon_maskable",
            "message_sound",
            "phone_host",
            "tailscale_login",
        ]
        .contains(f)
        {
            continue;
        }
        assert_eq!(
            all["settings"][f]["source"], "file",
            "{f} is in the file: {fields}"
        );
        assert_eq!(
            all["settings"][f]["value"], out["settings"][f]["value"],
            "{f}: the file says another value than the default"
        );
    }
    assert!(both, "the phone fields are shown: {fields}");

    // The work copy's, with pictures where it names them (the built-in mark stands in for its
    // own, which are not in the repository).
    let pics = home.path().join(".config/mission-control/gilfoyle");
    std::fs::create_dir_all(&pics).unwrap();
    for (from, to) in [
        ("mark-512.png", "face.png"),
        ("mark-512.png", "icon.png"),
        ("mark-maskable-512.png", "icon-maskable.png"),
    ] {
        std::fs::copy(repo.join("page/img").join(from), pics.join(to)).unwrap();
    }
    let work = repo.join("examples/gilfoyle/config.toml");
    let (code, out) = mc_clean(
        home.path(),
        &[("MC_CONFIG", work.to_str().unwrap())],
        &["config"],
        "",
    );
    assert_eq!(code, 0, "{out}");
    let s = &out["settings"];
    assert_eq!(s["agent_name"]["value"], "Gilfoyle");
    assert_eq!(s["session"]["value"], "gilfoyle");
    assert_eq!(s["accent"]["source"], "default");
    assert_eq!(s["port"]["source"], "default");
    assert_eq!(
        s["state_dir"]["value"],
        json!(
            home.path()
                .join("Development/acme/.orchestration/mission-control/state")
                .display()
                .to_string()
        )
    );
    assert_eq!(
        s["face"]["value"],
        json!(pics.join("face.png").display().to_string())
    );
    assert_eq!(
        s["icon"]["value"],
        json!(pics.join("icon.png").display().to_string())
    );
    assert_eq!(
        s["icon_maskable"]["value"],
        json!(pics.join("icon-maskable.png").display().to_string())
    );
}

/// With no settings file the agent is "Chief of Staff" and nothing the page or `mc` shows
/// names Gilfoyle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_settings_nothing_says_gilfoyle() {
    use common::hub::*;
    let (tmp, dir) = common::fresh();
    let hub = start_with(tmp, dir, Opts::default()).await;
    for p in mc::hub::page::PATHS.iter().copied().chain(["/"]) {
        let r = hub.get(p, None).await;
        assert_eq!(r.status, 200, "{p}");
        let text = String::from_utf8_lossy(&r.bytes).to_lowercase();
        assert!(!text.contains("gilfoyle"), "{p} names Gilfoyle");
    }
    let home = tempfile::tempdir().unwrap();
    for args in [&["--help"][..], &["config"][..]] {
        let env = mc::cli::Env::new(
            [("HOME".to_string(), home.path().display().to_string())],
            std::env::current_dir().unwrap(),
            mc::clock::Zone::Fixed(time::UtcOffset::UTC),
        );
        let argv = std::iter::once("mc")
            .chain(args.iter().copied())
            .map(String::from);
        let out = mc::cli::run(argv, &env, b"");
        let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
        assert!(!text.contains("gilfoyle"), "mc {args:?}: {text}");
    }
}

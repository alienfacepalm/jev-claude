//! The release check and `jev-claude --update` (SPEC 14, 14.1). A loopback server stands in for
//! the releases page and for the installer script, and the real programs run from a folder laid
//! out as a release install.

mod common;

use common::*;
use jev_claude_core::http::ProxyBody;
use jev_claude_core::http::bytes_compat::Bytes;
use jev_claude_core::jsjson::Value;
use jev_claude_core::timefmt::parse_iso;
use jev_claude_core::update::{
    check_install, latest_release, launch_check, read_state, release_state, status_segment, update_notice,
    version_of_tag, wants_check, write_state,
};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;

const NOW: &str = "2027-01-02T12:00:00.000Z";

fn reply(status: u16, headers: Vec<(String, String)>, body: &str) -> Reply {
    Reply { status, headers, body: ProxyBody::Full(Some(Bytes::from(body.to_string()))) }
}

/// A releases page whose latest release is `tag`, which also serves `script` as the installer.
async fn releases(tag: &str, script: &str) -> (String, Arc<std::sync::Mutex<Vec<Seen>>>) {
    let (tag, script) = (tag.to_string(), script.to_string());
    serve(Arc::new(move |seen: &Seen| {
        if seen.url == "/releases/latest" {
            let to = format!("https://example.invalid/releases/tag/{tag}");
            reply(302, vec![("location".into(), to)], "")
        } else if seen.url.starts_with("/install.") {
            reply(200, vec![("content-type".into(), "text/plain; charset=utf-8".into())], &script)
        } else {
            reply(404, vec![], "not found")
        }
    }))
    .await
}

fn program(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// A release install of `version` holding the launcher and the update checker.
fn install(base: &Path, version: &str) -> PathBuf {
    let root = base.join("jev-claude-rust");
    let skill = root.join(".claude").join("skills").join("jev-calibrate");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "skill").unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    for (name, built) in
        [("jev-claude", env!("CARGO_BIN_EXE_jev-claude")), ("jev-update-check", env!("CARGO_BIN_EXE_jev-update-check"))]
    {
        std::fs::copy(built, root.join("bin").join(program(name))).unwrap();
    }
    std::fs::write(root.join("package.json"), format!(r#"{{"name":"jev-claude","version":"{version}"}}"#)).unwrap();
    root
}

async fn run(root: &Path, name: &str, args: &[&str], url: &str, home: &Path) -> Output {
    let script = if cfg!(windows) { "install.ps1" } else { "install.sh" };
    tokio::process::Command::new(root.join("bin").join(program(name)))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("JEV_RELEASE_URL", format!("{url}/releases"))
        .env("JEV_INSTALLER_URL", format!("{url}/{script}"))
        .env_remove("JEV_VERSION")
        .env_remove("JEV_ROOT")
        .output()
        .await
        .unwrap()
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// An installer that does what the real ones do to the install folder: renames it aside, and puts
/// a new one in its place.
fn swapping_installer() -> &'static str {
    if cfg!(windows) {
        "$d = $env:JEV_INSTALL_DIR\n\
         [System.IO.Directory]::Move($d, \"$d.old\")\n\
         New-Item -ItemType Directory $d | Out-Null\n\
         Set-Content -LiteralPath (Join-Path $d 'package.json') -Value '{\"version\":\"9.9.9\"}' -Encoding ascii\n\
         Remove-Item -Recurse -Force -LiteralPath \"$d.old\"\n"
    } else {
        "set -e\nd=\"$JEV_INSTALL_DIR\"\nmv \"$d\" \"$d.old\"\nmkdir \"$d\"\n\
         echo '{\"version\":\"9.9.9\"}' > \"$d/package.json\"\nrm -rf \"$d.old\"\n"
    }
}

#[test]
fn only_a_plain_release_tag_is_a_version() {
    assert_eq!(version_of_tag("v0.15.1"), Some("0.15.1"));
    assert_eq!(version_of_tag("1.2.3-beta.1"), Some("1.2.3-beta.1"));
    for tag in ["", "v", "latest", "v1.2", "v1.2.3.4", "v1.2.x", "v1..3", "v1.2.3-", "v1.2.3;rm", "v1.2.3 ", "vv1.2.3"]
    {
        assert_eq!(version_of_tag(tag), None, "{tag:?}");
    }
    assert_eq!(version_of_tag("v1.2.3-\u{1b}[31m"), None, "no terminal control characters");
}

#[tokio::test]
async fn the_latest_release_is_read_from_the_redirect() {
    let (url, seen) = releases("v1.4.0", "").await;
    assert_eq!(latest_release(&format!("{url}/releases")).await.as_deref(), Some("1.4.0"));
    assert_eq!(seen.lock().unwrap()[0].method, "HEAD");
    assert_eq!(latest_release(&format!("{url}/nowhere")).await, None, "not a redirect");
    assert_eq!(latest_release("file:///tmp/releases").await, None, "a mirror on disk is not asked");
    assert_eq!(latest_release("http://127.0.0.1:1/releases").await, None, "nothing listening");
}

#[test]
fn a_failed_release_check_keeps_what_the_last_one_found() {
    let now = parse_iso(NOW).unwrap();
    let found = release_state(Some("1.0.0"), Some("1.1.0"), None, now);
    assert_eq!(found, json(&format!(r#"{{"checkedAt":"{NOW}","available":true,"latest":"1.1.0"}}"#)));
    assert_eq!(release_state(Some("1.0.0"), None, Some(&found), now), found);
    assert_eq!(
        release_state(Some("1.0.0"), None, None, now),
        json(&format!(r#"{{"checkedAt":"{NOW}","available":false}}"#))
    );
    assert_eq!(release_state(Some("1.1.0"), Some("1.1.0"), None, now).get("available"), &Value::Bool(false));
}

#[test]
fn a_start_prints_the_last_finding_and_claims_the_next_check() {
    let dir = temp_dir("jev-upgrade-start-");
    let root = install(&dir, "1.0.0");
    let file = dir.join("update.json");
    let now = parse_iso(NOW).unwrap();
    assert_eq!(launch_check(&root, &file, now), (None, true), "no state yet");
    assert_eq!(launch_check(&root, &file, now + 1000.0), (None, false), "already claimed");
    write_state(&json(r#"{"checkedAt":"2027-01-01T00:00:00.000Z","available":true,"latest":"1.1.0"}"#), &file);
    let (notice, due) = launch_check(&root, &file, now);
    assert_eq!(notice.as_deref(), Some("[jev] Update available: 1.0.0 -> 1.1.0. Run `jev-claude --update`."));
    assert!(due);
    let stamped = read_state(&file).unwrap();
    assert_eq!(stamped.get("latest"), &s("1.1.0"), "the finding survives the stamp");
}

#[tokio::test]
async fn a_release_install_is_checked_against_the_releases_page_not_git() {
    let (url, _) = releases("v2.0.0", "").await;
    let dir = temp_dir("jev-upgrade-check-");
    let root = install(&dir, "1.0.0");
    let state = check_install(&root, &format!("{url}/releases"), None).await;
    assert_eq!(state.get("available"), &Value::Bool(true));
    assert_eq!(state.get("latest"), &s("2.0.0"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_update_checker_records_the_latest_release() {
    let (url, _) = releases("v2.0.0", "").await;
    let dir = temp_dir("jev-upgrade-checker-");
    let root = install(&dir, "1.0.0");
    let out = run(&root, "jev-update-check", &[], &url, &dir).await;
    assert!(out.status.success(), "{}", said(&out));
    let state = read_state(&dir.join(".jev-claude").join("update.json")).expect("a state file");
    assert_eq!(state.get("latest"), &s("2.0.0"));
}

#[tokio::test(flavor = "multi_thread")]
async fn update_on_the_latest_release_runs_no_installer() {
    let (url, seen) = releases("v1.0.0", "exit 1").await;
    let dir = temp_dir("jev-upgrade-current-");
    let root = install(&dir, "1.0.0");
    let out = run(&root, "jev-claude", &["--update"], &url, &dir).await;
    assert!(out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("1.0.0 is already up to date"), "{}", said(&out));
    assert!(seen.lock().unwrap().iter().all(|r| !r.url.starts_with("/install.")));
}

#[tokio::test(flavor = "multi_thread")]
async fn update_replaces_the_folder_it_is_running_from() {
    let (url, _) = releases("v9.9.9", swapping_installer()).await;
    let dir = temp_dir("jev-upgrade-swap-");
    let root = install(&dir, "1.0.0");
    let out = run(&root, "jev-claude", &["--update"], &url, &dir).await;
    assert!(out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("updating jev-claude 1.0.0 -> 9.9.9"), "{}", said(&out));
    let package = std::fs::read_to_string(root.join("package.json")).unwrap();
    assert!(package.contains("9.9.9"), "{package}");
    assert!(!dir.join("jev-claude-rust.old").exists(), "the replaced install could be deleted");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_installer_is_reported_and_leaves_the_install() {
    let (url, _) = releases("v9.9.9", "exit 7").await;
    let dir = temp_dir("jev-upgrade-fail-");
    let root = install(&dir, "1.0.0");
    let out = run(&root, "jev-claude", &["--update"], &url, &dir).await;
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(root.join("bin").join(program("jev-claude")).is_file(), "the program is back in its place");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installer_that_cannot_be_downloaded_is_a_failure() {
    let (url, _) = releases("v9.9.9", "").await;
    let dir = temp_dir("jev-upgrade-nodownload-");
    let root = install(&dir, "1.0.0");
    let out = tokio::process::Command::new(root.join("bin").join(program("jev-claude")))
        .arg("--update")
        .current_dir(&*dir)
        .env("HOME", &*dir)
        .env("USERPROFILE", &*dir)
        .env("JEV_RELEASE_URL", format!("{url}/releases"))
        .env("JEV_INSTALLER_URL", format!("{url}/missing"))
        .env_remove("JEV_VERSION")
        .env_remove("JEV_ROOT")
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
}

#[tokio::test(flavor = "multi_thread")]
async fn installer_settings_in_the_settings_file_reach_the_installer() {
    let script = if cfg!(windows) {
        "Write-Host \"ver=[$env:JEV_VERSION] rel=[$env:JEV_RELEASE_URL] key=[$env:JEV_API_KEY]\""
    } else {
        "echo \"ver=[$JEV_VERSION] rel=[$JEV_RELEASE_URL] key=[$JEV_API_KEY]\""
    };
    let (url, _) = releases("v9.9.9", script).await;
    let dir = temp_dir("jev-upgrade-settings-");
    let root = install(&dir, "1.0.0");
    let file = if cfg!(windows) { "install.ps1" } else { "install.sh" };
    std::fs::write(
        dir.join(".jev-claude.env"),
        format!("JEV_VERSION=v0.11.0\nJEV_RELEASE_URL={url}/releases\nJEV_API_KEY=secret\n"),
    )
    .unwrap();
    let mut command = tokio::process::Command::new(root.join("bin").join(program("jev-claude")));
    command.arg("--update").current_dir(&*dir).env("HOME", &*dir).env("USERPROFILE", &*dir);
    for key in ["JEV_VERSION", "JEV_RELEASE_URL", "JEV_API_KEY", "JEV_ROOT"] {
        command.env_remove(key);
    }
    // The stand-in installer, never the real one: this name is read from the real environment only.
    command.env("JEV_INSTALLER_URL", format!("{url}/{file}"));
    let out = command.output().await.unwrap();
    assert!(out.status.success(), "{}", said(&out));
    assert!(said(&out).contains(&format!("ver=[v0.11.0] rel=[{url}/releases] key=[]")), "{}", said(&out));
}

#[test]
fn only_a_folder_an_update_left_is_removed() {
    let dir = temp_dir("jev-upgrade-leftovers-");
    let root = install(&dir, "1.0.0");
    let beside = |name: &str, files: &[&str]| {
        let folder = dir.join(format!("jev-claude-rust.{name}"));
        std::fs::create_dir(&folder).unwrap();
        for file in files {
            std::fs::write(folder.join(file), "x").unwrap();
        }
        folder
    };
    let ours = beside("running.41", &["jev-claude.exe"]);
    let theirs = beside("running.2024", &["notes.txt"]);
    let mixed = beside("running.2025", &["jev-claude.exe", "notes.txt"]);
    let named = beside("running.old", &["jev-claude.exe"]);
    jev_claude_core::upgrade::remove_leftovers(&root);
    assert_eq!(ours.exists(), !cfg!(windows), "only Windows leaves these folders");
    assert!(theirs.join("notes.txt").is_file());
    assert!(mixed.join("notes.txt").is_file() && mixed.join("jev-claude.exe").is_file());
    assert!(named.join("jev-claude.exe").is_file());
}

fn git(cwd: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A clone whose programs are a tiny crate, so that `--update` really builds.
#[tokio::test(flavor = "multi_thread")]
async fn a_clone_whose_build_failed_is_not_up_to_date() {
    let dir = temp_dir("jev-upgrade-clone-");
    let (upstream, clone) = (dir.join("upstream"), dir.join("clone"));
    let skill = upstream.join(".claude").join("skills").join("jev-calibrate");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::create_dir_all(upstream.join("rust").join("src")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(upstream.join(name), text).unwrap();
    let main = "rust/src/main.rs";
    write(".claude/skills/jev-calibrate/SKILL.md", "skill");
    write(".gitignore", "target/\n");
    write("package.json", r#"{"name":"jev-claude","version":"1.0.0"}"#);
    write(
        "rust/Cargo.toml",
        "[package]\nname = \"jev-claude\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\n",
    );
    write("rust/Cargo.lock", "version = 3\n\n[[package]]\nname = \"jev-claude\"\nversion = \"0.0.0\"\n");
    write(main, "fn main() {}\n");
    git(&upstream, &["init", "-q", "-b", "master"]);
    let commit = |message: &str| {
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-q", "-m", message]);
    };
    commit("first");
    git(&dir, &["clone", "-q", &upstream.to_string_lossy(), &clone.to_string_lossy()]);

    let built = clone.join("rust").join("target").join("release").join(program("jev-claude"));
    std::fs::create_dir_all(built.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_jev-claude"), &built).unwrap();
    let update = || {
        let mut command = tokio::process::Command::new(&built);
        command.arg("--update").current_dir(&*dir).env("HOME", &*dir).env("USERPROFILE", &*dir);
        for key in ["JEV_ROOT", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET"] {
            command.env_remove(key);
        }
        command.output()
    };

    write("package.json", r#"{"name":"jev-claude","version":"2.0.0"}"#);
    write(main, "compile_error!(\"broken\");\n");
    commit("broken");
    for attempt in ["the update", "the same again, with nothing to fetch"] {
        let out = update().await.unwrap();
        assert_eq!(out.status.code(), Some(1), "{attempt}: {}", said(&out));
        assert!(said(&out).contains("building the update exited with 101"), "{attempt}: {}", said(&out));
    }

    write(main, "fn main() { println!(\"rebuilt\"); }\n");
    commit("fixed");
    let out = update().await.unwrap();
    assert!(out.status.success(), "{}", said(&out));
    let out = tokio::process::Command::new(&built).output().await.unwrap();
    assert!(said(&out).contains("rebuilt"), "the program was replaced: {}", said(&out));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_installer_that_changes_nothing_is_not_an_update() {
    let (url, _) = releases("v9.9.9", "# a script cut short: only its comments arrived").await;
    let dir = temp_dir("jev-upgrade-nothing-");
    let root = install(&dir, "1.0.0");
    let out = run(&root, "jev-claude", &["--update"], &url, &dir).await;
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(said(&out).contains("still 1.0.0"), "{}", said(&out));
}

#[tokio::test]
async fn a_renamed_repository_still_announces_releases() {
    let (url, _) = serve(Arc::new(|seen: &Seen| {
        let to = match seen.url.as_str() {
            "/old/latest" => format!("http://{}/new/latest", seen.header("host").unwrap()),
            "/new/latest" => "https://example.invalid/new/tag/v3.0.0".to_string(),
            _ => return reply(404, vec![], ""),
        };
        reply(301, vec![("location".into(), to)], "")
    }))
    .await;
    assert_eq!(latest_release(&format!("{url}/old")).await.as_deref(), Some("3.0.0"));
}

#[test]
fn only_a_plain_version_reaches_the_terminal() {
    let hostile = s("99.0.0\u{1b}[2J");
    let mut state = jev_claude_core::jsjson::Object::new();
    state.insert("available", Value::Bool(true));
    state.insert("latest", hostile);
    assert_eq!(update_notice(Some(&Value::Object(state)), Some("1.0.0")), None);
}

#[test]
fn a_finding_belongs_to_the_install_it_was_made_for() {
    let dir = temp_dir("jev-upgrade-shared-");
    let root = install(&dir, "1.0.0");
    let file = dir.join("update.json");
    let now = parse_iso(NOW).unwrap();
    write_state(
        &json(&format!(r#"{{"checkedAt":"{NOW}","available":true,"latest":"1.1.0","root":"elsewhere"}}"#)),
        &file,
    );
    assert_eq!(launch_check(&root, &file, now), (None, true), "another install's check says nothing here");
    assert_eq!(status_segment(&root, &file), None);
    write_state(&json(&format!(r#"{{"checkedAt":"{NOW}","available":true,"latest":"1.1.0"}}"#)), &file);
    assert_eq!(status_segment(&root, &file).as_deref(), Some("update 1.1.0: jev-claude --update"));
}

#[test]
fn an_oversized_or_unwritable_state_starts_nothing_twice() {
    let dir = temp_dir("jev-upgrade-state-");
    let root = install(&dir, "1.0.0");
    let file = dir.join("update.json");
    std::fs::write(&file, "[".repeat(6000)).unwrap();
    assert_eq!(read_state(&file), None);
    let blocked = dir.join("blocked");
    std::fs::create_dir(&blocked).unwrap();
    assert_eq!(launch_check(&root, &blocked, parse_iso(NOW).unwrap()), (None, false), "no stamp, no check");
}

#[test]
fn only_a_persons_session_in_a_terminal_looks_for_releases() {
    assert!(wants_check(true, false, false, false));
    assert!(!wants_check(false, false, false, false), "piped");
    assert!(!wants_check(true, true, false, false), "a subcommand");
    assert!(!wants_check(true, false, true, false), "an editor's process wrapper");
    assert!(!wants_check(true, false, false, true), "turned off");
}

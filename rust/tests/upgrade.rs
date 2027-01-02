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
    check_install, latest_release, launch_check, read_state, release_state, version_of_tag, write_state,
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

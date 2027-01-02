//! The update library (SPEC 14).

use crate::fsx::{rename_over, temp_name};
use crate::http::{Url, bytes_compat::Bytes, connect};
use crate::jsjson::{self, Object, Value};
use crate::jsstr::trim_str;
use crate::osdirs::{home_dir, simplify};
use crate::process::{RunOptions, run_with_timeout};
use crate::timefmt::{iso, now_ms, parse_iso};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

/// `<home>/.jev-claude/update.json`, fixed at start (a cache of the latest release, so an earlier
/// release's copy under `~/.jev-router/` is not read).
pub static UPDATE_FILE: LazyLock<PathBuf> = LazyLock::new(|| home_dir().join(".jev-claude").join("update.json"));

/// How long a check stays fresh.
pub const CHECK_EVERY_MS: f64 = 6.0 * 60.0 * 60.0 * 1000.0;

/// Where releases are published; `JEV_RELEASE_URL` names a mirror, as for the installers.
pub const RELEASES_URL: &str = "https://github.com/alienfacepalm/jev-claude/releases";

const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const LOCAL_TIMEOUT: Duration = Duration::from_millis(5_000);

/// Runs `git -C <root> args...`; Ok(trimmed stdout) or Err(message).
fn git(root: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let root_s = root.to_string_lossy().into_owned();
    let mut all = vec!["-C", root_s.as_str()];
    all.extend_from_slice(args);
    let opts = RunOptions {
        timeout,
        env: vec![("GIT_TERMINAL_PROMPT".into(), "0".into())],
        capture_stderr: true,
        ..Default::default()
    };
    let command = format!("git {}", all.join(" "));
    let out = run_with_timeout("git", &all, &opts).map_err(|e| format!("spawn git {e}"))?;
    if out.timed_out {
        return Err(format!("Command failed: {command} (timed out)"));
    }
    if !out.success {
        return Err(format!("Command failed: {command}\n{}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(trim_str(&String::from_utf8_lossy(&out.stdout)).to_string())
}

/// The state file, when it holds an object (arrays count, as `typeof` says "object").
pub fn read_state(file: &Path) -> Option<Value> {
    let v = jsjson::parse_bytes(&std::fs::read(file).ok()?).ok()?;
    matches!(v, Value::Object(_) | Value::Array(_)).then_some(v)
}

/// Writes the update state to `file`, creating its directory; errors are ignored.
pub fn write_state(state: &Value, file: &Path) {
    let _ = (|| -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = temp_name(file);
        std::fs::write(&temp, jsjson::to_bytes(state))?;
        rename_over(&temp, file)
    })();
}

/// Whether the last check is missing, unreadable, from the future, or at least `every_ms` old.
pub fn is_check_due(state: Option<&Value>, now: f64, every_ms: f64) -> bool {
    let at = state.and_then(|s| s.get("checkedAt").as_str()).and_then(|s| s.as_str().and_then(parse_iso));
    match at {
        None => true,
        Some(at) => now - at >= every_ms || at > now,
    }
}

/// `Number.parseInt(n, 10) || 0` for one dotted part.
fn parse_int(part: &str) -> f64 {
    let t = crate::jsstr::trim_str(part);
    let (sign, digits) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    let run: String = digits.chars().take_while(char::is_ascii_digit).collect();
    if run.is_empty() {
        return 0.0;
    }
    let v = sign * run.parse::<f64>().unwrap_or(0.0);
    if v == 0.0 { 0.0 } else { v }
}

/// Compares dotted release numbers; negative when `a` is older. Pre-release tags are ignored.
pub fn compare_versions(a: &str, b: &str) -> f64 {
    let parts = |v: &str| -> Vec<f64> { v.split('-').next().unwrap_or("").split('.').map(parse_int).collect() };
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let diff = x.get(i).copied().unwrap_or(0.0) - y.get(i).copied().unwrap_or(0.0);
        if diff != 0.0 {
            return diff;
        }
    }
    0.0
}

/// The one line printed at launch, or None.
pub fn update_notice(state: Option<&Value>, current: Option<&str>) -> Option<String> {
    let state = state?;
    let current = current.filter(|c| !c.is_empty())?;
    if !state.get("available").truthy() || !state.get("latest").truthy() {
        return None;
    }
    let latest = state.get("latest").to_js_string().to_string_lossy();
    if compare_versions(&latest, current) <= 0.0 {
        return None;
    }
    Some(format!("[jev] Update available: {current} -> {latest}. Run `jev-claude --update`."))
}

/// The `version` in `<root>/package.json`.
pub fn installed_version(root: &Path) -> Value {
    let Ok(bytes) = std::fs::read(root.join("package.json")) else { return Value::Null };
    match jsjson::parse_bytes(&bytes) {
        Ok(v) if !v.is_nullish() => v.get("version").or(&Value::Null).clone(),
        _ => Value::Null,
    }
}

/// What `inspectClone` found.
#[derive(Debug, Clone, PartialEq)]
pub enum CloneCheck {
    /// The checkout can be updated.
    Ok {
        /// The checked-out branch.
        branch: String,
        /// The local commit.
        head: String,
        /// The commit just fetched from the remote branch (`FETCH_HEAD`).
        remote: String,
        /// Whether the remote has commits the checkout lacks.
        behind: bool,
    },
    /// The checkout cannot be updated, and why.
    Refused(String),
}

fn canonical(p: &Path) -> Option<String> {
    let real = simplify(std::fs::canonicalize(p).ok()?);
    let s = real.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    Some(if cfg!(windows) { s.to_lowercase() } else { s })
}

fn first_line(message: &str) -> String {
    message.split('\n').next().unwrap_or("").to_string()
}

/// Whether `root` is a clean clone on a branch this tool may fast-forward.
pub fn inspect_clone(root: &Path) -> CloneCheck {
    match git(root, &["rev-parse", "--show-toplevel"], LOCAL_TIMEOUT) {
        Ok(top) => {
            let same = match (canonical(Path::new(&top)), canonical(root)) {
                (Some(a), Some(b)) => a == b,
                _ => return CloneCheck::Refused("this folder is not a git clone".into()),
            };
            if !same {
                return CloneCheck::Refused("this folder is not a git clone of its own".into());
            }
        }
        Err(_) => return CloneCheck::Refused("this folder is not a git clone".into()),
    }
    let Ok(branch) = git(root, &["symbolic-ref", "--short", "HEAD"], LOCAL_TIMEOUT) else {
        return CloneCheck::Refused("the checkout is not on a branch".into());
    };
    let result = (|| -> Result<CloneCheck, String> {
        if !git(root, &["status", "--porcelain", "--untracked-files=no"], LOCAL_TIMEOUT)?.is_empty() {
            return Ok(CloneCheck::Refused("there are local changes in the checkout".into()));
        }
        git(root, &["fetch", "--quiet", "origin", &branch], FETCH_TIMEOUT)?;
        let head = git(root, &["rev-parse", "HEAD"], LOCAL_TIMEOUT)?;
        let remote = git(root, &["rev-parse", "FETCH_HEAD"], LOCAL_TIMEOUT)?;
        let ok = |behind| CloneCheck::Ok { branch: branch.clone(), head: head.clone(), remote: remote.clone(), behind };
        if head == remote {
            return Ok(ok(false));
        }
        let is_ancestor =
            |older: &str, newer: &str| git(root, &["merge-base", "--is-ancestor", older, newer], LOCAL_TIMEOUT).is_ok();
        if is_ancestor("FETCH_HEAD", "HEAD") {
            return Ok(ok(false));
        }
        if !is_ancestor("HEAD", "FETCH_HEAD") {
            return Ok(CloneCheck::Refused(format!("local {branch} has commits that origin/{branch} does not")));
        }
        Ok(ok(true))
    })();
    result.unwrap_or_else(|e| CloneCheck::Refused(format!("could not reach origin ({})", first_line(&e))))
}

fn version_at(root: &Path, git_ref: &str) -> Value {
    let Ok(text) = git(root, &["show", &format!("{git_ref}:package.json")], LOCAL_TIMEOUT) else {
        return Value::Null;
    };
    match jsjson::parse(&text) {
        Ok(v) if !v.is_nullish() => v.get("version").or(&Value::Null).clone(),
        _ => Value::Null,
    }
}

/// One update check, as the state file records it.
pub fn check_for_update(root: &Path, now: f64) -> Value {
    let mut o = Object::new();
    o.insert("checkedAt", iso(now).into());
    match inspect_clone(root) {
        CloneCheck::Ok { behind: true, remote, .. } => {
            let latest = version_at(root, "FETCH_HEAD");
            o.insert("available", Value::Bool(latest.truthy()));
            o.insert("latest", latest);
            o.insert("remote", remote.into());
        }
        _ => o.insert("available", Value::Bool(false)),
    }
    Value::Object(o)
}

/// [`check_for_update`] at the current time.
pub fn check_for_update_now(root: &Path) -> Value {
    check_for_update(root, now_ms())
}

/// The releases address in effect: `JEV_RELEASE_URL`, else [`RELEASES_URL`].
pub fn releases_url() -> String {
    let set = crate::envx::get("JEV_RELEASE_URL").filter(|u| !u.is_empty());
    set.map_or_else(|| RELEASES_URL.to_string(), |u| u.trim_end_matches('/').to_string())
}

/// The version a release tag names: `v1.2.3` or `1.2.3`, with an optional `-suffix` of letters,
/// digits and dots. Anything else is None: the value arrives from the network and is printed to the
/// terminal.
pub fn version_of_tag(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let (numbers, suffix) = match version.split_once('-') {
        Some((n, s)) => (n, Some(s)),
        None => (version, None),
    };
    let digits = |p: &str| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit());
    let numbers_ok = numbers.split('.').count() == 3 && numbers.split('.').all(digits);
    let suffix_ok = suffix
        .is_none_or(|s| !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'));
    (numbers_ok && suffix_ok).then_some(version)
}

/// The latest release's version: `<releases>/latest` redirects to `.../tag/<tag>`, so one request
/// answers it, with no API and no body to parse. None on any failure, or when `releases` is not an
/// `http(s)` address or does not redirect (a `file://` mirror).
pub async fn latest_release(releases: &str) -> Option<String> {
    let url = Url::parse(&format!("{releases}/latest")).ok()?;
    let request = async {
        let mut send = connect(&url).await.ok()?;
        let request = hyper::Request::builder()
            .method("HEAD")
            .uri(&url.pathname)
            .header("host", url.host())
            .header("user-agent", format!("jev-claude/{}", crate::repo::release_version()))
            .body(http_body_util::Full::new(Bytes::new()))
            .ok()?;
        let response = send.send_request(request).await.ok()?;
        if !response.status().is_redirection() {
            return None;
        }
        let location = response.headers().get("location")?.to_str().ok()?.to_string();
        let (_, tag) = location.rsplit_once("/tag/")?;
        version_of_tag(tag).map(str::to_string)
    };
    tokio::time::timeout(FETCH_TIMEOUT, request).await.ok().flatten()
}

/// One release check for an install that is not a git clone, as the state file records it. When the
/// release could not be read, what the `previous` check found is kept.
pub fn release_state(current: Option<&str>, latest: Option<&str>, previous: Option<&Value>, now: f64) -> Value {
    let mut o = Object::new();
    o.insert("checkedAt", iso(now).into());
    if let Some(latest) = latest {
        let newer = current.is_some_and(|c| compare_versions(latest, c) > 0.0);
        o.insert("available", Value::Bool(newer));
        o.insert("latest", latest.into());
    } else {
        match previous.map(|p| (p.get("available"), p.get("latest"))) {
            Some((available, latest)) if latest.truthy() => {
                o.insert("available", available.clone());
                o.insert("latest", latest.clone());
            }
            _ => o.insert("available", Value::Bool(false)),
        }
    }
    Value::Object(o)
}

/// The look `jev-update-check` makes: [`check_for_update`] for a git clone, and the latest release
/// against the installed version for everything else.
pub async fn check_install(root: &Path, releases: &str, previous: Option<&Value>) -> Value {
    if root.join(".git").exists() {
        return check_for_update_now(root);
    }
    let latest = latest_release(releases).await;
    release_state(crate::repo::version_in(root).as_deref(), latest.as_deref(), previous, now_ms())
}

/// What a start does with the state file: the notice to print, and whether a new check is due. A
/// due check is stamped at once, keeping what the last one found, so that starts made while it runs
/// (or after it fails) do not start another for [`CHECK_EVERY_MS`].
pub fn launch_check(root: &Path, file: &Path, now: f64) -> (Option<String>, bool) {
    let state = read_state(file);
    let notice = update_notice(state.as_ref(), crate::repo::version_in(root).as_deref());
    let due = is_check_due(state.as_ref(), now, CHECK_EVERY_MS);
    if due {
        let mut stamped = match state {
            Some(Value::Object(o)) => o,
            _ => Object::new(),
        };
        stamped.insert("checkedAt", iso(now).into());
        write_state(&Value::Object(stamped), file);
    }
    (notice, due)
}

/// Whether these changed files (paths from `git diff --name-only`, so always `/`-separated) mean the
/// clone has to be built again before the update takes effect: anything under `rust/` (the code,
/// `Cargo.toml`, `Cargo.lock`) changes the programs, while docs, skills and the root `package.json`
/// (whose version the programs read at run time) do not. A root `pnpm-lock.yaml` still counts, as
/// the frozen golden case `needs-install` pins; the Rust edition has none, so it never appears.
pub fn needs_install(changed: &[&str]) -> bool {
    changed.iter().any(|f| *f == "pnpm-lock.yaml" || f.starts_with("rust/"))
}

/// `applyUpdate(root, {install})`, as the object it resolves (SPEC 14). `install` is the clone's
/// build step (for example `cargo build --release --locked` in `rust/`), run in `root` after the
/// fast-forward when [`needs_install`] says so; a non-zero exit reports `failed`.
pub fn apply_update(root: &Path, install: Option<&dyn Fn(&Path) -> i32>) -> Value {
    let mut o = Object::new();
    let (behind, _) = match inspect_clone(root) {
        CloneCheck::Refused(reason) => {
            o.insert("status", "refused".into());
            o.insert("reason", reason.into());
            return Value::Object(o);
        }
        CloneCheck::Ok { behind, remote, .. } => (behind, remote),
    };
    let from = installed_version(root);
    if !behind {
        o.insert("status", "current".into());
        o.insert("version", from);
        return Value::Object(o);
    }
    let result = (|| -> Result<Value, String> {
        let diff = git(root, &["diff", "--name-only", "HEAD", "FETCH_HEAD"], LOCAL_TIMEOUT)?;
        let changed: Vec<&str> = diff.split('\n').collect();
        git(root, &["merge", "--ff-only", "FETCH_HEAD"], FETCH_TIMEOUT)?;
        let to = installed_version(root);
        if needs_install(&changed) {
            let code = install.map_or(0, |f| f(root));
            if code != 0 {
                let mut f = Object::new();
                f.insert("status", "failed".into());
                f.insert("reason", format!("building the update exited with {code}").into());
                f.insert("from", from.clone());
                f.insert("to", to);
                return Ok(Value::Object(f));
            }
        }
        let mut u = Object::new();
        u.insert("status", "updated".into());
        u.insert("from", from.clone());
        u.insert("to", to);
        Ok(Value::Object(u))
    })();
    result.unwrap_or_else(|e| {
        let mut f = Object::new();
        f.insert("status", "failed".into());
        f.insert("reason", first_line(&e).into());
        f.insert("from", from);
        Value::Object(f)
    })
}

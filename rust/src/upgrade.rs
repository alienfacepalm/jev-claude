//! `jev-claude --update` (SPEC 14.1): brings this install up to the latest release. A release
//! install runs the release installer, the same line a user would; a git clone fast-forwards and
//! builds.

use crate::envx;
use crate::process::{RunOptions, run_with_timeout};
use crate::update;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const INSTALLER_BASE: &str = "https://raw.githubusercontent.com/alienfacepalm/jev-claude/master";

/// The file [`step_aside`] leaves beside the install.
const PROGRAM: &str = "jev-claude.exe";

/// The installer's settings that a settings file may hold. `loadEnv` keeps those values inside this
/// process, so the installer is given them explicitly. The API keys are not among them: one from a
/// project's `.env` would be saved to the user's own settings file.
const INSTALLER_SETTINGS: [&str; 6] =
    ["JEV_VERSION", "JEV_RELEASE_URL", "JEV_BIN_DIR", "JEV_NO_MODIFY_PATH", "JEV_ASSUME_YES", "JEV_INSTALL_CLAUDE"];

fn say(text: &str) {
    eprintln!("[jev] {text}");
}

/// The installer script for this platform. `JEV_INSTALLER_URL` replaces it for tests, and only
/// from the real environment: what it names is run.
fn installer_url() -> String {
    let file = if cfg!(windows) { "install.ps1" } else { "install.sh" };
    std::env::var("JEV_INSTALLER_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| format!("{INSTALLER_BASE}/{file}"))
}

/// The command that downloads the installer and runs it over `root`. The address travels as data
/// (a variable or a positional argument), never as part of the script text.
pub fn installer_command(root: &Path, url: &str) -> Command {
    let mut command;
    if cfg!(windows) {
        command = Command::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor \
             [Net.SecurityProtocolType]::Tls12; irm $env:JEV_INSTALLER_URL | iex",
        ]);
        command.env("JEV_INSTALLER_URL", url);
        // A PowerShell 7 parent's module path breaks Windows PowerShell's own modules.
        command.env_remove("PSModulePath");
    } else {
        command = Command::new("bash");
        // The whole script is fetched before any of it runs, so a failed or cut-off download is a
        // failure and not an empty, successful run.
        command.args([
            "-c",
            "s=$(if command -v curl >/dev/null 2>&1; then curl -fsSL \"$1\"; else wget -qO- \"$1\"; fi) || exit 1; \
             [ -n \"$s\" ] || exit 1; printf '%s\\n' \"$s\" | bash",
            "jev-update",
            url,
        ]);
    }
    for key in INSTALLER_SETTINGS {
        if let Some(value) = envx::get(key).filter(|v| !v.is_empty()) {
            command.env(key, value);
        }
    }
    // An update leaves PATH, shell profiles and links as the install was made.
    command.env("JEV_INSTALL_DIR", root).env("JEV_UPDATE", "1");
    // Not from inside the folder being replaced, which would keep Windows from renaming it.
    if let Some(parent) = root.parent() {
        command.current_dir(parent);
    }
    command
}

/// The folders a Windows MSI install can be in: the one it recorded, and its default (which also
/// covers a profile path that `reg` prints in a code page this cannot read).
fn msi_folders() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![];
    }
    let mut folders = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        folders.push(PathBuf::from(local).join("Programs").join("jev-claude"));
    }
    let opts = RunOptions { timeout: Duration::from_secs(5), ..Default::default() };
    let args = ["query", r"HKCU\Software\alienfacepalm\jev-claude", "/v", "InstallFolder"];
    if let Some(out) = run_with_timeout("reg", &args, &opts).ok().filter(|o| o.success) {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some((_, folder)) = text.lines().find_map(|l| l.split_once("REG_SZ")) {
            folders.push(PathBuf::from(folder.trim()));
        }
    }
    folders
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The name beside `root` that holds the program running an update, without its process id.
fn aside_prefix(root: &Path) -> Option<String> {
    Some(format!("{}.running.", root.file_name()?.to_string_lossy()))
}

/// Whether `dir` holds nothing but the program [`step_aside`] moves there (or nothing at all).
fn holds_only_the_program(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| {
        entries.all(|e| e.is_ok_and(|e| e.file_name() == PROGRAM && e.file_type().is_ok_and(|t| t.is_file())))
    })
}

/// Removes what earlier updates left beside `root`. A folder whose program still runs stays, and so
/// does one holding anything else: the name alone does not make it ours.
pub fn remove_leftovers(root: &Path) {
    if !cfg!(windows) {
        return; // only Windows needs the program set aside
    }
    let (Some(parent), Some(prefix)) = (root.parent(), aside_prefix(root)) else { return };
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours =
            name.strip_prefix(&prefix).is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        let dir = entry.path();
        // (`is_dir` is false for a link, which is never followed.)
        if ours && entry.file_type().is_ok_and(|t| t.is_dir()) && holds_only_the_program(&dir) {
            let _ = std::fs::remove_file(dir.join(PROGRAM));
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

/// Windows will not delete or overwrite a program while it runs: the installer could not remove
/// the install it replaced, and a clone's build could not write the new program. It does allow
/// the running file to be moved, so this moves it out of `root` and leaves a copy that is not
/// running in its place.
fn step_aside(root: &Path) -> std::io::Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let inside = match (std::fs::canonicalize(&exe), std::fs::canonicalize(root)) {
        (Ok(exe), Ok(root)) => exe.starts_with(root),
        _ => false,
    };
    let (Some(parent), Some(prefix), true) = (root.parent(), aside_prefix(root), inside) else {
        return Ok(());
    };
    let aside = parent.join(format!("{prefix}{}", std::process::id()));
    std::fs::create_dir_all(&aside)?;
    // The copy is complete before anything moves, so only two renames separate the two states.
    let moved = aside.join(PROGRAM);
    let copy = exe.with_extension("exe.new");
    std::fs::copy(&exe, &copy)?;
    std::fs::rename(&exe, &moved)?;
    if let Err(e) = std::fs::rename(&copy, &exe) {
        if std::fs::rename(&moved, &exe).is_err() {
            say(&format!("the program is now at {}; move it back to {}", moved.display(), exe.display()));
        }
        return Err(e);
    }
    Ok(())
}

fn update_clone(root: &Path) -> i32 {
    let result = update::apply_update(root, None);
    let field = |key: &str| result.get(key).to_js_string().to_string_lossy();
    let status = field("status");
    // Built even when nothing was fetched: the checkout may be ahead of its programs, after an
    // earlier build that failed or a `git pull` by hand. Cargo does nothing when they are current.
    if matches!(status.as_str(), "current" | "updated") {
        if let Err(e) = step_aside(root) {
            say(&format!("not updated: could not set the running program aside: {e}"));
            return 1;
        }
        let mut cargo = Command::new("cargo");
        cargo.args(["build", "--release", "--locked"]).current_dir(root.join("rust"));
        let problem = match cargo.status() {
            Ok(s) if s.success() => None,
            Ok(s) => Some(format!("building the update exited with {}", s.code().unwrap_or(1))),
            Err(e) => Some(format!("could not run cargo to build the update: {e}")),
        };
        if let Some(problem) = problem {
            say(&format!("not updated: {problem}"));
            return 1;
        }
    }
    match status.as_str() {
        "current" => {
            say(&format!("jev-claude {} is already up to date.", field("version")));
            0
        }
        "updated" => {
            say(&format!("updated {} -> {}; it takes effect on the next start.", field("from"), field("to")));
            0
        }
        _ => {
            say(&format!("not updated: {}", field("reason")));
            1
        }
    }
}

async fn update_release(root: &Path) -> i32 {
    if msi_folders().iter().any(|folder| same_folder(folder, root)) {
        say("this copy was installed with the Windows MSI. Install the newer one over it:");
        say(&format!("  {}/latest/download/jev-claude-windows-x64.msi", update::releases_url()));
        return 1;
    }
    let current = crate::repo::version_in(root).unwrap_or_else(|| "0.0.0".to_string());
    // The release the installer is expected to leave behind, when that is known.
    let mut expected = None;
    if !envx::truthy("JEV_VERSION") {
        match update::latest_release(&update::releases_url()).await {
            Some(latest) if update::compare_versions(&latest, &current) <= 0.0 => {
                say(&format!("jev-claude {current} is already up to date."));
                return 0;
            }
            Some(latest) => {
                say(&format!("updating jev-claude {current} -> {latest} with the release installer"));
                expected = Some(latest);
            }
            None => say("could not read the latest release; running the release installer"),
        }
    }
    if let Err(e) = step_aside(root) {
        say(&format!("not updated: could not set the running program aside: {e}"));
        return 1;
    }
    // Ctrl+C reaches the installer too, which cleans up after itself; waiting for it keeps the
    // shell's prompt from returning under its output.
    tokio::spawn(async {
        loop {
            if tokio::signal::ctrl_c().await.is_err() {
                return;
            }
        }
    });
    let command = installer_command(root, &installer_url());
    match tokio::process::Command::from(command).status().await {
        // An installer can exit 0 having done nothing (a script cut short on the way), so the
        // install itself is read back.
        Ok(status) if status.success() => {
            let installed = crate::repo::version_in(root).unwrap_or_else(|| "0.0.0".to_string());
            match expected {
                Some(expected) if update::compare_versions(&installed, &expected) < 0.0 => {
                    say(&format!("not updated: the installer ran, but this install is still {installed}."));
                    1
                }
                _ => 0,
            }
        }
        Ok(_) => {
            say("the installer did not finish; see its output above.");
            1
        }
        Err(e) => {
            say(&format!("not updated: could not start the installer: {e}"));
            1
        }
    }
}

/// `jev-claude --update`: the exit code, 0 when the install is up to date afterwards.
pub async fn run(root: Option<&Path>) -> i32 {
    let Some(root) = root else {
        say("cannot tell where jev-claude is installed; run the installer line from the README instead.");
        return 1;
    };
    remove_leftovers(root);
    if root.join(".git").exists() { update_clone(root) } else { update_release(root).await }
}

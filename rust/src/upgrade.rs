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

fn say(text: &str) {
    eprintln!("[jev] {text}");
}

/// The installer script for this platform; `JEV_INSTALLER_URL` replaces it (for tests).
fn installer_url() -> String {
    let file = if cfg!(windows) { "install.ps1" } else { "install.sh" };
    envx::get("JEV_INSTALLER_URL").filter(|u| !u.is_empty()).unwrap_or_else(|| format!("{INSTALLER_BASE}/{file}"))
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
    command.env("JEV_INSTALL_DIR", root);
    command
}

/// The folder the Windows MSI recorded, if it installed jev-claude.
fn msi_folder() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let opts = RunOptions { timeout: Duration::from_secs(5), ..Default::default() };
    let args = ["query", r"HKCU\Software\alienfacepalm\jev-claude", "/v", "InstallFolder"];
    let out = run_with_timeout("reg", &args, &opts).ok().filter(|o| o.success)?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (_, folder) = text.lines().find_map(|l| l.split_once("REG_SZ"))?;
    Some(PathBuf::from(folder.trim()))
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

/// Removes what earlier updates left beside `root`. A folder whose program still runs stays.
pub fn remove_leftovers(root: &Path) {
    let (Some(parent), Some(prefix)) = (root.parent(), aside_prefix(root)) else { return };
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours =
            name.strip_prefix(&prefix).is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        if ours {
            let _ = std::fs::remove_dir_all(entry.path());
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
    let (Some(parent), Some(prefix), Some(name), true) = (root.parent(), aside_prefix(root), exe.file_name(), inside)
    else {
        return Ok(());
    };
    let aside = parent.join(format!("{prefix}{}", std::process::id()));
    std::fs::create_dir_all(&aside)?;
    let moved = aside.join(name);
    std::fs::rename(&exe, &moved)?;
    if let Err(e) = std::fs::copy(&moved, &exe) {
        let _ = std::fs::rename(&moved, &exe);
        return Err(e);
    }
    Ok(())
}

fn update_clone(root: &Path) -> i32 {
    if let Err(e) = step_aside(root) {
        say(&format!("not updated: could not set the running program aside: {e}"));
        return 1;
    }
    let build = |root: &Path| {
        let mut cargo = Command::new("cargo");
        cargo.args(["build", "--release", "--locked"]).current_dir(root.join("rust"));
        cargo.status().map_or(1, |s| s.code().unwrap_or(1))
    };
    let result = update::apply_update(root, Some(&build));
    let field = |key: &str| result.get(key).to_js_string().to_string_lossy();
    match field("status").as_str() {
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
    if msi_folder().is_some_and(|folder| same_folder(&folder, root)) {
        say("this copy was installed with the Windows MSI. Install the newer one over it:");
        say(&format!("  {}/latest/download/jev-claude-windows-x64.msi", update::releases_url()));
        return 1;
    }
    let current = crate::repo::version_in(root).unwrap_or_else(|| "0.0.0".to_string());
    let pinned = envx::truthy("JEV_VERSION");
    if !pinned {
        let latest = update::latest_release(&update::releases_url()).await;
        match latest {
            Some(latest) if update::compare_versions(&latest, &current) <= 0.0 => {
                say(&format!("jev-claude {current} is already up to date."));
                return 0;
            }
            Some(latest) => say(&format!("updating jev-claude {current} -> {latest} with the release installer")),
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
        Ok(status) if status.success() => 0,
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

//! The launcher (SPEC 10).

use jev_claude_core::config::AUTO_MODEL;
use jev_claude_core::env::{apply_child_env, load_process_env};
use jev_claude_core::envx;
use jev_claude_core::firstrun::{
    Answer, FIRST_RUN_FILE, LEGACY_FIRST_RUN_FILE, ask_yes_no, mark_offered, shadows_skill, should_offer, was_offered,
};
use jev_claude_core::jsjson::{self, Object, Value};
use jev_claude_core::launch::{
    command_for, is_claude_subcommand, is_stream_session, launch_spec, resolve_command, wrapped_claude,
};
use jev_claude_core::log::LOG_FILE;
use jev_claude_core::osdirs::home_dir;
use jev_claude_core::proxy::{ProxyHandle, ProxyOptions, start_proxy};
use jev_claude_core::settings::{USER_SETTINGS, read_saved_model, restore_saved_model, saved_model_memo};
use jev_claude_core::status::{settings_file, write_private};
use jev_claude_core::{timefmt, update, upgrade};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};

/// What runs on every exit path once routing has started: close the proxy, put the saved model
/// back.
#[derive(Default)]
struct Cleanup {
    proxy: Option<ProxyHandle>,
    saved_model: Option<Value>,
    /// The update notice, said again once Claude Code has left the screen.
    notice: Option<String>,
}

impl Cleanup {
    fn run(&mut self) {
        if let Some(mut proxy) = self.proxy.take() {
            proxy.close();
        }
        if let Some(previous) = self.saved_model.take() {
            restore_saved_model(&previous, &USER_SETTINGS);
        }
        // Claude Code's full-screen view hides what was printed before it until it ends.
        if let Some(notice) = self.notice.take() {
            eprint(&format!("{notice}\n"));
        }
    }
}

type SharedCleanup = Arc<Mutex<Cleanup>>;

fn exit_with(cleanup: &SharedCleanup, code: i32) -> ! {
    cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner).run();
    let _ = std::io::stderr().flush();
    std::process::exit(code);
}

fn eprint(text: &str) {
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// The `--settings` pair that installs this edition's status line, or nothing (10.1).
fn status_line_args() -> Vec<String> {
    if envx::truthy("JEV_NO_STATUSLINE") {
        return vec![];
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    for dir in [cwd.join(".claude"), home_dir().join(".claude")] {
        let parsed = std::fs::read(dir.join("settings.json")).ok().and_then(|b| jsjson::parse_bytes(&b).ok());
        if parsed.is_some_and(|v| !v.is_nullish() && v.get("statusLine").truthy()) {
            return vec![];
        }
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let name = if cfg!(windows) { "jev-statusline.exe" } else { "jev-statusline" };
    let statusline = exe.parent().map_or_else(|| PathBuf::from(name), |d| d.join(name));
    let command = format!("\"{}\"", statusline.to_string_lossy());
    let mut line = Object::new();
    line.insert("type", "command".into());
    line.insert("command", command.into());
    let mut settings = Object::new();
    settings.insert("statusLine", Value::Object(line));
    let file = settings_file();
    if write_private(&file, &jsjson::to_bytes(&Value::Object(settings))).is_err() {
        return vec![];
    }
    vec!["--settings".to_string(), file.to_string_lossy().into_owned()]
}

/// Asks the first-run question, with Ctrl+C as an interrupt.
async fn ask_first_run(question: &'static str) -> Option<Answer> {
    let read = tokio::task::spawn_blocking(move || {
        let stdin = std::io::stdin();
        let mut input = stdin.lock();
        ask_yes_no(question, &mut input, &mut std::io::stderr())
    });
    tokio::select! {
        answer = read => Some(answer.unwrap_or(Answer::None)),
        _ = tokio::signal::ctrl_c() => None,
    }
}

/// Starts `jev-update-check`, from beside this program, to run on after it: it shares neither the
/// terminal nor the terminal's signals.
fn start_update_check() {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut command = std::process::Command::new(exe.with_file_name(if cfg!(windows) {
        "jev-update-check.exe"
    } else {
        "jev-update-check"
    }));
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Not in the user's folder, which it would keep from being removed while it runs.
    command.current_dir(home_dir());
    // Nobody is watching it, so nothing it runs (git's fetch of a clone) may ask for a sign-in.
    let mut quiet = vec![
        ("GCM_INTERACTIVE".to_string(), "never".to_string()),
        ("SSH_ASKPASS_REQUIRE".to_string(), "never".to_string()),
    ];
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
        quiet.push(("GIT_SSH_COMMAND".to_string(), "ssh -oBatchMode=yes".to_string()));
    }
    apply_child_env(&mut command, &quiet);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0200); // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let _ = command.spawn();
}

/// Keeps Ctrl+C (and Ctrl+Break) from ending the launcher: Claude Code decides (step 8).
fn ignore_interrupts() {
    tokio::spawn(async {
        loop {
            if tokio::signal::ctrl_c().await.is_err() {
                return;
            }
        }
    });
    #[cfg(windows)]
    tokio::spawn(async {
        if let Ok(mut brk) = tokio::signal::windows::ctrl_break() {
            while brk.recv().await.is_some() {}
        }
    });
}

/// Resolves when the console closes, the user logs off, or the system shuts down (Windows), or
/// when SIGHUP or SIGTERM arrives (Unix). On Unix it yields the signal's number, so that the same
/// signal can be forwarded to Claude Code (step 8).
async fn hangup() -> Option<i32> {
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_close, ctrl_logoff, ctrl_shutdown};
        let (Ok(mut close), Ok(mut logoff), Ok(mut shutdown)) = (ctrl_close(), ctrl_logoff(), ctrl_shutdown()) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = close.recv() => {},
            _ = logoff.recv() => {},
            _ = shutdown.recv() => {},
        }
        None
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut hup), Ok(mut term)) = (signal(SignalKind::hangup()), signal(SignalKind::terminate())) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = hup.recv() => Some(SignalKind::hangup().as_raw_value()),
            _ = term.recv() => Some(SignalKind::terminate().as_raw_value()),
        }
    }
    #[cfg(not(any(unix, windows)))]
    std::future::pending().await
}

/// Sends `signal` to the process `pid`, as SPEC 10 requires.
#[cfg(unix)]
#[allow(unsafe_code)] // kill(2) through a one-line FFI declaration, as osdirs declares getuid.
fn forward_signal(pid: u32, signal: i32) {
    unsafe extern "C" {
        fn kill(pid: std::os::raw::c_int, sig: std::os::raw::c_int) -> std::os::raw::c_int;
    }
    let Ok(pid) = std::os::raw::c_int::try_from(pid) else { return };
    // SAFETY: kill(2) takes two plain integers and has no memory preconditions. A failure (the
    // child has already gone) is reported by its return value, ignored because the caller's
    // wait() observes the exit either way.
    let _ = unsafe { kill(pid, signal) };
}

/// Ends Claude Code with this process on Windows (SPEC 10). An editor extension stops its process
/// wrapper with `TerminateProcess`, which skips every cleanup here; without this, the extension's
/// Claude Code would keep running. Claude Code goes into a job that is killed when its last handle,
/// held only by this process, closes. `SILENT_BREAKAWAY_OK` keeps the programs Claude Code itself
/// starts out of the job, so they outlive it exactly as they would without `jev-claude`. Best
/// effort: a failure leaves the child as before.
#[cfg(windows)]
#[allow(non_snake_case, non_camel_case_types, unsafe_code)] // Win32 FFI, as osdirs declares it.
fn end_child_with_this_process(child: &tokio::process::Child) {
    use std::ffi::c_void;
    #[repr(C)]
    struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
        PerProcessUserTimeLimit: i64,
        PerJobUserTimeLimit: i64,
        LimitFlags: u32,
        MinimumWorkingSetSize: usize,
        MaximumWorkingSetSize: usize,
        ActiveProcessLimit: u32,
        Affinity: usize,
        PriorityClass: u32,
        SchedulingClass: u32,
    }
    #[repr(C)]
    struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION,
        IoInfo: [u64; 6],
        ProcessMemoryLimit: usize,
        JobMemoryLimit: usize,
        PeakProcessMemoryUsed: usize,
        PeakJobMemoryUsed: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK: u32 = 0x1000;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    let Some(process) = child.raw_handle() else { return };
    let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            PerProcessUserTimeLimit: 0,
            PerJobUserTimeLimit: 0,
            LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
            MinimumWorkingSetSize: 0,
            MaximumWorkingSetSize: 0,
            ActiveProcessLimit: 0,
            Affinity: 0,
            PriorityClass: 0,
            SchedulingClass: 0,
        },
        IoInfo: [0; 6],
        ProcessMemoryLimit: 0,
        JobMemoryLimit: 0,
        PeakProcessMemoryUsed: 0,
        PeakJobMemoryUsed: 0,
    };
    let Ok(len) = u32::try_from(std::mem::size_of_val(&info)) else { return };
    // SAFETY: plain Win32 calls on a job handle created here and the live child's process handle,
    // with a pointer to a fully initialised `repr(C)` struct of the length passed. The job handle
    // is deliberately left open: it closes when this process ends, however it ends, and that is
    // what kills the job.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let set = SetInformationJobObject(job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, (&raw const info).cast(), len);
        if set == 0 || AssignProcessToJobObject(job, process) == 0 {
            CloseHandle(job);
        }
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if status.signal().is_some() {
            return 1;
        }
    }
    status.code().unwrap_or(1)
}

#[tokio::main]
async fn main() {
    jev_claude_core::init();
    let saved_model_before = read_saved_model(&USER_SETTINGS, &saved_model_memo());
    load_process_env();

    let mut cli: Vec<String> = std::env::args().skip(1).collect();
    // Started as an editor extension's process wrapper (SPEC 10.4, experimental): the first
    // argument is the extension's own Claude Code, which runs in place of the one on PATH and is
    // not passed on to it.
    let wrapped = wrapped_claude(&cli);
    let as_wrapper = wrapped.is_some();
    if as_wrapper {
        cli.remove(0);
    }
    let root = jev_claude_core::repo::root();
    // `--update` updates jev-claude itself and starts no session (SPEC 14.1).
    if !as_wrapper && cli.first().is_some_and(|a| a == "--update") {
        std::process::exit(upgrade::run(root).await);
    }
    let mut args = cli.clone();
    // `jev-claude mcp list` and the like manage Claude Code, they do not start a session: they
    // get none of what a session gets (`--add-dir`, which they reject, the proxy, the status
    // line) and run on `childEnv()` alone (SPEC 10.3). As a process wrapper, only the extension's
    // chat sessions are routed; its helper commands run untouched (SPEC 10.4).
    let passthrough = is_claude_subcommand(&cli) || (as_wrapper && !is_stream_session(&cli));
    if let (Some(root), false) = (root, passthrough) {
        args.push("--add-dir".into());
        args.push(root.to_string_lossy().into_owned());
    }
    let mut extra_env: Vec<(String, String)> = envx::overlay();

    let Some(claude) = wrapped.or_else(|| resolve_command("claude", None, None, cfg!(windows))) else {
        eprint(
            "[jev] Claude Code is not installed, or `claude` is not on your PATH.\n\
             [jev] jev-claude runs the real Claude Code CLI; install it first:\n\
             [jev]   https://code.claude.com/docs/en/setup\n",
        );
        std::process::exit(1);
    };

    let cwd = std::env::current_dir().unwrap_or_default();
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut update_notice = None;
    if let Some(root) = root {
        if update::wants_check(interactive, passthrough, as_wrapper, false) {
            upgrade::remove_leftovers(root);
        }
        if update::wants_check(interactive, passthrough, as_wrapper, envx::truthy("JEV_NO_UPDATE_CHECK")) {
            // Never waits on the network: the notice is what the last background check found.
            let (notice, due) = update::launch_check(root, &update::UPDATE_FILE, timefmt::now_ms());
            if let Some(notice) = &notice {
                eprint(&format!("{notice}\n"));
            }
            update_notice = notice;
            if due {
                start_update_check();
            }
        }
    }
    if should_offer(
        &cli,
        interactive,
        was_offered(&FIRST_RUN_FILE) || was_offered(&LEGACY_FIRST_RUN_FILE),
        shadows_skill(&cwd, root),
    ) {
        let answer = ask_first_run(
            "[jev] First run: check your jev-claude router setup now with /jev-calibrate?\n\
             [jev] It only reads your setup and changes nothing, using a little of your Claude usage. [Y/n] ",
        )
        .await;
        match answer {
            None => std::process::exit(130),
            Some(Answer::None) => {}
            Some(a) => {
                mark_offered(a == Answer::Yes, &FIRST_RUN_FILE);
                if a == Answer::Yes {
                    args.insert(0, "/jev-calibrate check".into());
                }
            }
        }
    }

    ignore_interrupts();
    let cleanup: SharedCleanup = Arc::new(Mutex::new(Cleanup { notice: update_notice, ..Cleanup::default() }));

    if passthrough {
        // Nothing to set up: the subcommand runs on `extra_env` as it stands.
    } else if envx::truthy("JEV_API_KEY") || envx::truthy("TYPESAFE_API_KEY") {
        let inherited = envx::get("ANTHROPIC_BASE_URL").filter(|u| !u.is_empty());
        let options = ProxyOptions { upstream_url: inherited.clone(), discover: true, ..Default::default() };
        let proxy = match start_proxy(options).await {
            Ok(p) => p,
            // A malformed ANTHROPIC_BASE_URL: say so and stop before Claude Code starts.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                eprint(&format!("[jev] {e}\n"));
                std::process::exit(1);
            }
            Err(e) => {
                eprint(&format!("[jev] could not start the proxy: {e}\n"));
                std::process::exit(1);
            }
        };
        if let (Some(url), true) = (&inherited, envx::truthy("JEV_DEBUG")) {
            eprint(&format!("[jev] upstream {url}\n"));
        }
        let mut set = vec![
            ("ANTHROPIC_BASE_URL".to_string(), format!("http://127.0.0.1:{}", proxy.port)),
            ("CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY".to_string(), "1".to_string()),
            ("ANTHROPIC_CUSTOM_MODEL_OPTION".to_string(), AUTO_MODEL.to_string()),
            ("ANTHROPIC_CUSTOM_MODEL_OPTION_NAME".to_string(), "jev-claude router".to_string()),
            (
                "ANTHROPIC_CUSTOM_MODEL_OPTION_DESCRIPTION".to_string(),
                "Route each turn to the cheapest model that can do it".to_string(),
            ),
            (
                "ANTHROPIC_CUSTOM_MODEL_OPTION_SUPPORTED_CAPABILITIES".to_string(),
                "thinking,adaptive_thinking,interleaved_thinking,effort,max_effort".to_string(),
            ),
            ("CLAUDE_CODE_DISABLE_UNKNOWN_MODEL_WINDOW_ENFORCEMENT".to_string(), "1".to_string()),
        ];
        if !envx::truthy("ANTHROPIC_MODEL") {
            set.push(("ANTHROPIC_MODEL".to_string(), AUTO_MODEL.to_string()));
        }
        extra_env.extend(set);
        {
            let mut c = cleanup.lock().unwrap();
            c.proxy = Some(proxy);
            c.saved_model = Some(saved_model_before);
        }
        // An extension shows no status line, and may pass a `--settings` of its own, which a
        // later one would replace (SPEC 10.4).
        if !as_wrapper {
            args.extend(status_line_args());
        }
        if envx::truthy("JEV_DEBUG") && std::io::stdout().is_terminal() {
            eprint(&format!("[jev] routing decisions -> {}\n", LOG_FILE.to_string_lossy()));
        }
    } else {
        eprint(&format!(
            "[jev] no JEV_API_KEY found - starting Claude Code without routing\n\
             [jev] set it in {} to enable routing\n",
            home_dir().join(".jev-claude.env").to_string_lossy()
        ));
    }

    let spec = launch_spec(&claude);
    let mut command = command_for(&spec, &args);
    // `childEnv`: the Jev key stays with jev; Claude Code gets everything else, including what
    // the settings files added.
    apply_child_env(&mut command, &extra_env);
    let mut child = match tokio::process::Command::from(command).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprint(&format!("[jev] could not start Claude Code: {e}\n"));
            exit_with(&cleanup, 1);
        }
    };
    #[cfg(windows)]
    end_child_with_this_process(&child);

    tokio::select! {
        status = child.wait() => {
            let code = status.map_or(1, exit_code);
            exit_with(&cleanup, code);
        }
        signal = hangup() => {
            // Step 8: forward the signal, then exit with Claude Code's code, or 1 after 5 s.
            #[cfg(unix)]
            if let (Some(signal), Some(pid)) = (signal, child.id()) {
                forward_signal(pid, signal);
            }
            #[cfg(not(unix))]
            {
                let _ = signal;
                // SPEC 10: killing the child is TerminateProcess on Windows.
                let _ = child.start_kill();
            }
            match tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await {
                Ok(Ok(status)) => exit_with(&cleanup, exit_code(status)),
                _ => exit_with(&cleanup, 1),
            }
        }
    }
}

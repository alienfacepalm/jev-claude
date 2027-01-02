//! Background update check (SPEC 14). With no repository root it does nothing.
use jev_claude_core::update;
use std::time::Duration;

/// The longest this program lives: git's own children can outlast the limits on git.
const LIFETIME: Duration = Duration::from_secs(60);

fn main() {
    jev_claude_core::init();
    std::thread::spawn(|| {
        std::thread::sleep(LIFETIME);
        std::process::exit(0);
    });
    // For `JEV_RELEASE_URL` in `~/.jev-claude.env`.
    jev_claude_core::env::load_process_env();
    let Some(root) = jev_claude_core::repo::root() else { return };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let previous = update::read_state(&update::UPDATE_FILE);
    let state = runtime.block_on(update::check_install(root, &update::releases_url(), previous.as_ref()));
    update::write_state(&state, &update::UPDATE_FILE);
}

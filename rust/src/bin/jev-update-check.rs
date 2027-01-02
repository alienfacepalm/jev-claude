//! Background update check (SPEC 14). With no repository root it does nothing.
use jev_claude_core::update;

fn main() {
    jev_claude_core::init();
    // For `JEV_RELEASE_URL` in `~/.jev-claude.env` when this is run by hand.
    jev_claude_core::env::load_process_env();
    let Some(root) = jev_claude_core::repo::root() else { return };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let previous = update::read_state(&update::UPDATE_FILE);
    let state = runtime.block_on(update::check_install(root, &update::releases_url(), previous.as_ref()));
    update::write_state(&state, &update::UPDATE_FILE);
}

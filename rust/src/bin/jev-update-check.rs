//! Background update check (SPEC 14). With no repository root it does nothing.
fn main() {
    jev_claude_core::init();
    let Some(root) = jev_claude_core::repo::root() else { return };
    let state = jev_claude_core::update::check_for_update_now(root);
    jev_claude_core::update::write_state(&state, &jev_claude_core::update::UPDATE_FILE);
}

//! The status line key behind /jev-legend (SPEC 13).
use std::io::Write;

fn main() {
    jev_claude_core::init();
    let legend = jev_claude_core::legend::format_legend(&jev_claude_core::icons::icons());
    let _ = std::io::stdout().write_all(format!("Status line key\n\n{legend}\n").as_bytes());
}

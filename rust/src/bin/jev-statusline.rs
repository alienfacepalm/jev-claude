//! Status line for Claude Code (SPEC 12).
use std::io::{Read, Write};

fn main() {
    jev_claude_core::init();
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let line = match jev_claude_core::statusline::render(&input, &jev_claude_core::icons::icons()) {
        Ok(line) => line,
        Err(message) => {
            // SPEC 20: an error on stderr, nothing on stdout, exit 1.
            let _ = writeln!(std::io::stderr(), "jev-statusline: {message}");
            std::process::exit(1);
        }
    };
    let mut out = std::io::stdout();
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}

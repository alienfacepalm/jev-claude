//! Status line for Claude Code (SPEC 12).
use jev_claude_core::{envx, repo, update};
use std::io::{Read, Write};

fn main() {
    jev_claude_core::init();
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let mut line = match jev_claude_core::statusline::render(&input, &jev_claude_core::icons::icons()) {
        Ok(line) => line,
        Err(message) => {
            // SPEC 20: an error on stderr, nothing on stdout, exit 1.
            let _ = writeln!(std::io::stderr(), "jev-statusline: {message}");
            std::process::exit(1);
        }
    };
    // A newer release goes at the end of the first line, where it lasts as long as the session.
    let newer = repo::root().filter(|_| !envx::truthy("JEV_NO_UPDATE_CHECK"));
    if let Some(segment) = newer.and_then(|root| update::status_segment(root, &update::UPDATE_FILE)) {
        let end = line.find('\n').unwrap_or(line.len());
        line.insert_str(end, &format!(" | {segment}"));
    }
    let mut out = std::io::stdout();
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}

//! Hosts one proxy and prints its port (SPEC 16.3).
use jev_claude_core::proxy::{ProxyOptions, start_proxy};
use std::io::Write;

#[tokio::main]
async fn main() {
    jev_claude_core::init();
    jev_claude_core::env::load_process_env();
    let upstream = jev_claude_core::envx::get("ANTHROPIC_BASE_URL").filter(|u| !u.is_empty());
    let proxy = match start_proxy(ProxyOptions { upstream_url: upstream, ..Default::default() }).await {
        Ok(p) => p,
        // A malformed ANTHROPIC_BASE_URL is the user's to fix, so it is reported as it stands.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
            eprintln!("[jev] {e}");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("[jev] could not start the proxy: {e}");
            std::process::exit(1);
        }
    };
    let mut out = std::io::stdout();
    let _ = writeln!(out, "PORT={}", proxy.port);
    let _ = out.flush();
    std::future::pending::<()>().await;
}

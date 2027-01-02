//! The proxy's own request for the model list (SPEC 7.2). Claude Code asks for the list only when
//! signed in with an API key or token of its own, so on a Claude subscription nothing else would
//! ever tell the proxy which models the account offers.

mod common;

use common::*;
use jev_claude_core::jsjson::Value;
use jev_claude_core::proxy::{ProxyOptions, RouteFn, start_proxy};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the account offers, as `/v1/models` answers it.
const LIST: &str = r#"{"data":[
    {"id":"claude-sonnet-6","display_name":"Claude Sonnet 6","created_at":"2027-01-01T00:00:00Z"},
    {"id":"claude-haiku-5-5","display_name":"Claude Haiku 5.5","created_at":"2026-06-01T00:00:00Z"}
],"has_more":false}"#;

struct Setup {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    menus: Arc<Mutex<Vec<Vec<String>>>>,
    _proxy: jev_claude_core::proxy::ProxyHandle,
    _dir: TempDir,
}

/// A proxy whose upstream answers `/v1/models` with `status`, recording the menu Jev is given.
async fn setup(status: u16) -> Setup {
    isolate_status();
    let (url, seen) = serve(Arc::new(move |r: &Seen| {
        if r.url.starts_with("/v1/models") {
            Reply::json(status, LIST)
        } else {
            Reply::json(200, r#"{"id":"msg_1","type":"message"}"#)
        }
    }))
    .await;
    let menus: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let log = menus.clone();
    let route: RouteFn = Arc::new(move |args| {
        log.lock().unwrap().push(args.models.iter().map(|m| m.id.to_string_lossy()).collect());
        Box::pin(async { Ok(None) })
    });
    let dir = temp_dir("jev-discovery-");
    let proxy = start_proxy(ProxyOptions {
        upstream_url: Some(url),
        route: Some(route),
        calibration_file: Some(dir.join("calibration.json")),
        discover: true,
    })
    .await
    .unwrap();
    Setup { port: proxy.port, seen, menus, _proxy: proxy, _dir: dir }
}

async fn turn(setup: &Setup, text: &str, headers: &[(&str, &str)]) -> Value {
    let body = json(&format!(
        r#"{{"model":"jev-claude","messages":[{{"role":"user","content":"{text}"}}],"tools":[{{"name":"Bash"}}]}}"#
    ));
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    let got = request(setup.port, "POST", "/v1/messages", &all, &jev_claude_core::jsjson::to_bytes(&body)).await;
    assert_eq!(got.status, 200);
    // The list is asked for beside the turn, not before it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    body
}

fn list_requests(setup: &Setup) -> Vec<Seen> {
    setup.seen.lock().unwrap().iter().filter(|r| r.url.starts_with("/v1/models")).cloned().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_sign_in_learns_of_a_new_model() {
    let s = setup(200).await;
    let headers = [("authorization", "Bearer subscription-token"), ("anthropic-beta", "oauth-2025-04-20")];
    turn(&s, "first", &headers).await;
    turn(&s, "second", &headers).await;

    let asked = list_requests(&s);
    assert_eq!(asked.len(), 1, "once, not once per turn");
    assert_eq!(asked[0].method, "GET");
    assert_eq!(asked[0].url, "/v1/models?limit=1000");
    assert_eq!(asked[0].header("authorization").as_deref(), Some("Bearer subscription-token"));
    assert_eq!(asked[0].header("anthropic-beta").as_deref(), Some("oauth-2025-04-20"));
    assert_eq!(asked[0].header("content-type"), None);
    let menus = s.menus.lock().unwrap();
    assert!(menus.last().unwrap().contains(&"claude-sonnet-6".to_string()), "{menus:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_a_sign_in_asks_for_nothing() {
    let s = setup(200).await;
    turn(&s, "first", &[]).await;
    assert!(list_requests(&s).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_list_leaves_routing_as_it_was() {
    let s = setup(401).await;
    turn(&s, "first", &[("x-api-key", "k")]).await;
    turn(&s, "second", &[("x-api-key", "k")]).await;
    assert_eq!(list_requests(&s).len(), 1, "a refusal is not retried at once");
    let menus = s.menus.lock().unwrap();
    assert_eq!(menus[0], menus[1]);
    assert!(!menus[1].contains(&"claude-sonnet-6".to_string()));
}

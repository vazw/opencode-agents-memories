//! Step 5 RED / GREEN: `GET /api/memories/{id}` — the full stored content.

mod common;

use common::fakes::{PROJECT_TAG, fake_services, memory_row};
use common::{api_request, app_state_with_api};
use mem_web::server::build_router;
use mem_web::web_auth::WebAuth;
use std::sync::Arc;

const API_TOKEN: &str = "test-token";
const USER_ID: &str = "probe@example.invalid";
const TAIL_MARKER: &str = " FULL-CONTENT-TAIL-MARKER";

fn router_with_fakes() -> (Arc<common::fakes::FakeBackend>, axum::Router) {
    let (backend, services) = fake_services();
    let state = app_state_with_api(
        WebAuth::new(None, None, "user"),
        Some(API_TOKEN),
        None,
        std::path::PathBuf::from("/tmp/unused-dist"),
        common::throwaway_log_dir(),
        services,
        USER_ID,
        "127.0.0.1",
    );
    (backend, build_router(Arc::new(state)))
}

/// A 400-char content ending with the tail marker: longer than the graph's
/// 96-char excerpt, so a handler that returns the excerpt reds.
fn full_content() -> String {
    format!("{}{}", "x".repeat(400 - TAIL_MARKER.len()), TAIL_MARKER)
}

fn seed_full_memory(backend: &common::fakes::FakeBackend) -> String {
    let id = "mem_detail_full";
    let mut row = memory_row(id, PROJECT_TAG);
    row.content = full_content();
    row.tags = Some("rust,graph".to_string());
    row.memory_type = Some("fact".to_string());
    row.is_pinned = true;
    row.project_name = Some("demo".to_string());
    row.updated_at = Some(2_000);
    backend.seed_memory(&backend.project_shard(), row);
    id.to_string()
}

#[tokio::test]
async fn test_get_memory_returns_the_full_content() {
    let (backend, router) = router_with_fakes();
    let id = seed_full_memory(&backend);
    let response = api_request(
        router,
        "GET",
        &format!("/api/memories/{id}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    let data = &body["data"];
    let content = data["content"].as_str().expect("content string");
    assert!(
        content.contains(TAIL_MARKER),
        "full content, not an excerpt"
    );
    assert!(content.chars().count() >= 400);
    assert_eq!(data["tags"], serde_json::json!(["rust", "graph"]));
    assert_eq!(data["isPinned"], true);
    assert_eq!(data["containerTag"], PROJECT_TAG);
}

#[tokio::test]
async fn test_get_memory_missing_id_is_404_envelope() {
    let (_backend, router) = router_with_fakes();
    let response = api_request(
        router,
        "GET",
        "/api/memories/no_such_memory",
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(
        response.status,
        404,
        "a missing id is 404, not a 200 business error: {}",
        response.body_string()
    );
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["success"], false);
    assert_eq!(body["error"], "Memory not found");
    assert!(body.get("data").is_none());
}

#[tokio::test]
async fn test_get_memory_requires_the_api_token() {
    let (backend, router) = router_with_fakes();
    let id = seed_full_memory(&backend);
    let response = api_request(router, "GET", &format!("/api/memories/{id}"), None, None).await;
    assert_eq!(
        response.status,
        401,
        "the new row is behind the token gate: {}",
        response.body_string()
    );
    // The seeded id is the one the list walk uses too: prove the route reads
    // it (a 401 without the token, 200 with it).
    let (backend, router) = router_with_fakes();
    let id = seed_full_memory(&backend);
    let response = api_request(
        router,
        "GET",
        &format!("/api/memories/{id}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body_string());
}

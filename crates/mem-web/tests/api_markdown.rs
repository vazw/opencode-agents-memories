//! The markdown backend's REST surface (blueprint 20261208-1103-markdown-vault-r5,
//! Step 5): `GET /api/markdown/status` and `POST /api/markdown/reindex`.
//!
//! Report-only is a **success**: a `POST` with no `confirm` answers `200` with
//! `deleted: 0`, the full `missingOnDisk` list and a non-null `confirmation` —
//! the only way a client obtains a token. A mismatched token and a held
//! reconcile both answer `409` with a fixed body that never echoes the token.
#![cfg(not(target_arch = "wasm32"))]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use common::fakes::{FakeBackend, PROJECT_TAG, USER_ID, fake_services};
use common::{RawResponse, api_request, app_state_with_api};
use mem_web::api::{ROUTE_TABLE, RouteExpectation};
use mem_web::server::build_router;
use mem_web::web_auth::WebAuth;

/// A router with the fake backend and a configured API token.
fn router_with_fakes() -> (Arc<FakeBackend>, axum::Router) {
    let (backend, services) = fake_services();
    let state = app_state_with_api(
        WebAuth::new(None, None, "user"),
        Some("test-token"),
        None,
        PathBuf::from("/tmp/unused-dist"),
        common::throwaway_log_dir(),
        services,
        USER_ID,
        "127.0.0.1",
    );
    (backend, build_router(Arc::new(state)))
}

/// The fixed `409` body of a mismatched confirmation.
const MISMATCH_BODY: &str =
    r#"{"success":false,"error":"confirmation does not match the current missing set"}"#;
/// The fixed `409` body of a held markdown reconcile (never the purge message).
const BUSY_BODY: &str = r#"{"success":false,"error":"a markdown reconcile is already running"}"#;
/// The fixed `200` business body of a reindex while the backend is off.
const NOT_ENABLED_BODY: &str = r#"{"success":false,"error":"markdown backend is not enabled"}"#;

fn body_json(response: &RawResponse) -> Value {
    serde_json::from_str(&response.body_string()).expect("the body is JSON")
}

#[tokio::test]
async fn test_markdown_routes_are_pinned_and_auth_gated() {
    let status = ROUTE_TABLE
        .iter()
        .find(|row| row.method == "GET" && row.path == "/api/markdown/status")
        .expect("the markdown status row is pinned");
    assert_eq!(status.expectation, RouteExpectation::Success);
    assert_eq!(status.module, "api/markdown.rs");

    let reindex = ROUTE_TABLE
        .iter()
        .find(|row| row.method == "POST" && row.path == "/api/markdown/reindex")
        .expect("the markdown reindex row is pinned");
    assert_eq!(reindex.expectation, RouteExpectation::Success);
    assert_eq!(reindex.module, "api/markdown.rs");

    let (_, router) = router_with_fakes();
    for (method, path) in [
        ("GET", format!("/api/markdown/status?tag={PROJECT_TAG}")),
        ("POST", format!("/api/markdown/reindex?tag={PROJECT_TAG}")),
    ] {
        let refused = api_request(router.clone(), method, &path, None, None).await;
        assert_eq!(
            refused.status,
            401,
            "{method} {path} without a token answered {}: {}",
            refused.status,
            refused.body_string()
        );
        let allowed = api_request(router.clone(), method, &path, Some("test-token"), None).await;
        assert_eq!(
            allowed.status,
            200,
            "{method} {path} with a token answered {}: {}",
            allowed.status,
            allowed.body_string()
        );
    }
}

#[tokio::test]
async fn test_markdown_routes_reject_an_invalid_tag() {
    let (backend, router) = router_with_fakes();

    for (method, path) in [
        ("GET", "/api/markdown/status?tag=project_x_../../pwn"),
        ("POST", "/api/markdown/reindex?tag=project_x_../../pwn"),
    ] {
        let response = api_request(router.clone(), method, path, Some("test-token"), None).await;
        assert_eq!(
            response.status,
            400,
            "{method} {path} answered {}: {}",
            response.status,
            response.body_string()
        );
        assert_eq!(
            response.body_string(),
            r#"{"success":false,"error":"Invalid container tag"}"#,
            "{method} {path} must never echo the tag"
        );
    }
    assert!(
        backend.calls().is_empty(),
        "a malformed tag never reaches the port: {:?}",
        backend.calls()
    );
}

#[tokio::test]
async fn test_reindex_without_a_confirm_returns_the_report_and_the_token() {
    let (backend, router) = router_with_fakes();
    let token = backend.set_markdown_missing(&["notes/gone.md"]);

    let response = api_request(
        router,
        "POST",
        &format!("/api/markdown/reindex?tag={PROJECT_TAG}"),
        Some("test-token"),
        None,
    )
    .await;

    assert_eq!(
        response.status,
        200,
        "report-only is a success, not an error: {}",
        response.body_string()
    );
    let body = body_json(&response);
    assert_eq!(body["success"], true);
    assert_eq!(
        body["data"]["deleted"],
        json!(0),
        "report-only deletes nothing"
    );
    assert_eq!(body["data"]["missingOnDisk"], json!(["notes/gone.md"]));
    assert_eq!(
        body["data"]["confirmation"],
        json!(token),
        "a non-empty missing set must hand the client the token"
    );
    assert_eq!(backend.markdown_deleted(), 0, "no row was deleted");
}

#[tokio::test]
async fn test_reindex_with_a_mismatched_confirm_is_409_and_deletes_nothing() {
    let (backend, router) = router_with_fakes();
    let token = backend.set_markdown_missing(&["notes/gone.md"]);
    let path = format!("/api/markdown/reindex?tag={PROJECT_TAG}");

    // (i) same count, different set: the stale token is refused with a fixed
    // body that never echoes it.
    let refused = api_request(
        router.clone(),
        "POST",
        &path,
        Some("test-token"),
        Some(r#"{"confirm":"1:deadbeef"}"#),
    )
    .await;
    assert_eq!(
        refused.status,
        409,
        "a mismatch is a conflict: {}",
        refused.body_string()
    );
    assert_eq!(refused.body_string(), MISMATCH_BODY);
    assert_eq!(backend.markdown_deleted(), 0, "a mismatch deletes nothing");

    // (ii) the current token deletes exactly the vanished row.
    let applied = api_request(
        router.clone(),
        "POST",
        &path,
        Some("test-token"),
        Some(&format!(r#"{{"confirm":"{token}"}}"#)),
    )
    .await;
    assert_eq!(
        applied.status,
        200,
        "the matching token applies: {}",
        applied.body_string()
    );
    assert_eq!(body_json(&applied)["data"]["deleted"], json!(1));
    assert_eq!(backend.markdown_deleted(), 1);

    // (iii) a held reconcile answers the markdown message, never the
    // consolidation/purge one.
    backend.set_markdown_busy(true);
    let busy = api_request(router, "POST", &path, Some("test-token"), None).await;
    assert_eq!(busy.status, 409, "{}", busy.body_string());
    assert_eq!(busy.body_string(), BUSY_BODY);
}

#[tokio::test]
async fn test_markdown_status_is_200_enabled_false_when_backend_is_off() {
    let (backend, router) = router_with_fakes();
    backend.set_markdown_enabled(false);

    let response = api_request(
        router.clone(),
        "GET",
        &format!("/api/markdown/status?tag={PROJECT_TAG}"),
        Some("test-token"),
        None,
    )
    .await;

    assert_eq!(
        response.status,
        200,
        "a disabled backend is a 200 status read, never a 404: {}",
        response.body_string()
    );
    let body = body_json(&response);
    assert_eq!(body["success"], true);
    assert_eq!(body["data"]["enabled"], false);
    assert_eq!(body["data"]["watcherActive"], false);

    // Reindex while off is the upstream business message at 200.
    let reindex = api_request(
        router,
        "POST",
        &format!("/api/markdown/reindex?tag={PROJECT_TAG}"),
        Some("test-token"),
        None,
    )
    .await;
    assert_eq!(reindex.status, 200, "{}", reindex.body_string());
    assert_eq!(reindex.body_string(), NOT_ENABLED_BODY);
}

//! The vault read slice: `GET /api/vault` and `GET /api/vault/{id}`.
//!
//! Two layers are pinned here. The `port_failure` cases observe the shared
//! failure mapping directly (no fake port needed), so the two new vault
//! variants keep their own status and fixed body. The router cases drive the
//! shipped router over a fake `VaultPort`.
#![cfg(not(target_arch = "wasm32"))]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use mem_web::api::ports::{ApiServices, PortError};
use mem_web::api::{INTERNAL_ERROR, UNAVAILABLE_MESSAGE, port_failure};
use mem_web::server::build_router;
use mem_web::web_auth::WebAuth;

use common::fakes::{self, FAKE_MISSING_VAULT_HASH, FAKE_VAULT_HASH, FakeBackend, PROJECT_TAG};

/// The exact `503` body of the encryption refusal.
const VAULT_503_BODY: &str = r#"{"success":false,"error":"verbatim tier unavailable: encryption disabled in this configuration"}"#;
/// The exact `413` body past the display cap.
const VAULT_413_BODY: &str =
    r#"{"success":false,"error":"verbatim entry is too large to display"}"#;

async fn helper_response(error: PortError) -> common::RawResponse {
    common::response_to_raw(port_failure("GET /api/verbatim", error)).await
}

#[tokio::test]
async fn test_port_failure_answers_503_for_the_encryption_refusal() {
    let response = helper_response(PortError::VaultEncryptionDisabled).await;

    assert_eq!(
        response.status,
        503,
        "the encryption refusal answered {}: {}",
        response.status,
        response.body_string()
    );
    assert_eq!(
        response.body.as_slice(),
        VAULT_503_BODY.as_bytes(),
        "unexpected 503 body: {}",
        response.body_string()
    );
}

#[tokio::test]
async fn test_port_failure_answers_413_past_the_cap() {
    let response = helper_response(PortError::VaultEntryTooLarge).await;

    assert_eq!(
        response.status,
        413,
        "an over-cap entry answered {}: {}",
        response.status,
        response.body_string()
    );
    assert_eq!(
        response.body.as_slice(),
        VAULT_413_BODY.as_bytes(),
        "unexpected 413 body: {}",
        response.body_string()
    );
}

#[tokio::test]
async fn test_port_failure_answers_501_for_an_unwired_port() {
    let response = helper_response(PortError::Unavailable).await;

    assert_eq!(response.status, 501, "{}", response.body_string());
    assert_eq!(
        response.body.as_slice(),
        format!(r#"{{"success":false,"error":"{UNAVAILABLE_MESSAGE}"}}"#).as_bytes(),
        "the unconsumed vault port still answers the stub class: {}",
        response.body_string()
    );
}

#[tokio::test]
async fn test_port_failure_answers_500_for_a_store_error() {
    let response = helper_response(PortError::Store("probe".into())).await;

    assert_eq!(response.status, 500, "{}", response.body_string());
    assert_eq!(
        response.body.as_slice(),
        format!(r#"{{"success":false,"error":"{INTERNAL_ERROR}"}}"#).as_bytes(),
        "a vault store fault keeps the fixed 500: {}",
        response.body_string()
    );
    assert!(
        !response.body_string().contains("probe"),
        "the store detail is never echoed: {}",
        response.body_string()
    );
}

// ---------------------------------------------------------------------------
// The router: tag/id/cursor validation, the 404 arm and the clamp
// ---------------------------------------------------------------------------

const API_TOKEN: &str = "test-token";
const MISSING_DIST: &str = "/nonexistent-mem-web-dist";

fn router_with(api: ApiServices) -> Router {
    let state = common::app_state_with_api(
        WebAuth::new(None, None, "user"),
        Some(API_TOKEN),
        None,
        PathBuf::from(MISSING_DIST),
        common::throwaway_log_dir(),
        api,
        "probe-user",
        "127.0.0.1",
    );
    build_router(Arc::new(state))
}

/// A router over the canonical fake bundle, plus the backend for inspection.
fn fake_router() -> (Arc<FakeBackend>, Router) {
    let (backend, services) = fakes::fake_services();
    (backend, router_with(services))
}

async fn get(router: Router, path: &str) -> common::RawResponse {
    common::api_request(router, "GET", path, Some(API_TOKEN), None).await
}

#[tokio::test]
async fn test_vault_list_rejects_a_malformed_tag_without_echo() {
    let (backend, router) = fake_router();
    let response = get(router, "/api/verbatim?tag=../../etc/passwd").await;

    assert_eq!(
        response.status,
        400,
        "a malformed tag answered {}: {}",
        response.status,
        response.body_string()
    );
    let body = response.body_string();
    assert!(!body.contains("etc"), "the tag is not echoed: {body}");
    assert!(!body.contains("passwd"), "the tag is not echoed: {body}");
    assert!(
        backend.calls().is_empty(),
        "a rejected tag never reaches the port: {:?}",
        backend.calls()
    );
}

#[tokio::test]
async fn test_vault_detail_rejects_a_non_64_hex_id() {
    let (backend, router) = fake_router();
    let response = get(router, &format!("/api/verbatim/ship-it?tag={PROJECT_TAG}")).await;

    assert_eq!(
        response.status,
        400,
        "a non-hex id answered {}: {}",
        response.status,
        response.body_string()
    );
    assert!(
        backend.calls().is_empty(),
        "the shape check precedes the port: {:?}",
        backend.calls()
    );
}

#[tokio::test]
async fn test_vault_detail_answers_404_for_a_missing_hash() {
    let (_backend, router) = fake_router();
    let response = get(
        router,
        &format!("/api/verbatim/{FAKE_MISSING_VAULT_HASH}?tag={PROJECT_TAG}"),
    )
    .await;

    assert_eq!(
        response.status,
        404,
        "a well-formed miss answered {}: {}",
        response.status,
        response.body_string()
    );
    assert_eq!(
        response.body.as_slice(),
        r#"{"success":false,"error":"Verbatim entry not found"}"#.as_bytes(),
        "unexpected 404 body: {}",
        response.body_string()
    );
}

#[tokio::test]
async fn test_vault_detail_answers_200_for_a_held_hash() {
    let (_backend, router) = fake_router();
    let response = get(
        router,
        &format!("/api/verbatim/{FAKE_VAULT_HASH}?tag={PROJECT_TAG}"),
    )
    .await;

    assert_eq!(
        response.status,
        200,
        "a held hash answered {}: {}",
        response.status,
        response.body_string()
    );
}

#[tokio::test]
async fn test_vault_list_rejects_a_half_cursor() {
    let (_backend, router) = fake_router();
    let response = get(
        router,
        &format!("/api/verbatim?tag={PROJECT_TAG}&beforeCreatedAt=1"),
    )
    .await;

    assert_eq!(
        response.status,
        400,
        "half a cursor answered {}: {}",
        response.status,
        response.body_string()
    );
    assert_eq!(
        response.body.as_slice(),
        r#"{"success":false,"error":"Invalid verbatim cursor"}"#.as_bytes(),
        "unexpected half-cursor body: {}",
        response.body_string()
    );
}

#[tokio::test]
async fn test_vault_list_passes_the_clamped_limit() {
    let (backend, router) = fake_router();
    let response = get(
        router,
        &format!("/api/verbatim?tag={PROJECT_TAG}&limit=10000"),
    )
    .await;
    assert_eq!(
        response.status,
        200,
        "an over-max limit answered {}: {}",
        response.status,
        response.body_string()
    );
    assert_eq!(
        backend
            .recorded_vault_list()
            .expect("the port was reached")
            .limit,
        200,
        "the handler forwards the clamped limit, not the raw value"
    );

    let (backend, router) = fake_router();
    let response = get(router, &format!("/api/verbatim?tag={PROJECT_TAG}&limit=0")).await;
    assert_eq!(
        response.status,
        400,
        "a zero limit answered {}: {}",
        response.status,
        response.body_string()
    );
    assert_eq!(
        response.body.as_slice(),
        r#"{"success":false,"error":"Invalid pagination parameters"}"#.as_bytes(),
        "unexpected zero-limit body: {}",
        response.body_string()
    );
    assert!(
        backend.recorded_vault_list().is_none(),
        "a refused limit never reaches the port"
    );
}

#[tokio::test]
async fn test_vault_list_answers_503_and_501_distinctly() {
    let (backend, services) = fakes::fake_services();
    backend.fail_vault_list(PortError::VaultEncryptionDisabled);
    let refusal = get(
        router_with(services),
        &format!("/api/verbatim?tag={PROJECT_TAG}"),
    )
    .await;
    assert_eq!(
        refusal.status,
        503,
        "the encryption refusal answered {}: {}",
        refusal.status,
        refusal.body_string()
    );
    assert_eq!(refusal.body.as_slice(), VAULT_503_BODY.as_bytes());

    let (backend, services) = fakes::fake_services();
    backend.fail_vault_list(PortError::Unavailable);
    let unwired = get(
        router_with(services),
        &format!("/api/verbatim?tag={PROJECT_TAG}"),
    )
    .await;
    assert_eq!(
        unwired.status,
        501,
        "an unwired port answered {}: {}",
        unwired.status,
        unwired.body_string()
    );
    assert_eq!(
        unwired.body.as_slice(),
        format!(r#"{{"success":false,"error":"{UNAVAILABLE_MESSAGE}"}}"#).as_bytes()
    );
    assert_ne!(
        refusal.status, unwired.status,
        "the two failures must be distinguishable by status alone"
    );
}

#[tokio::test]
async fn test_the_old_vault_api_paths_stay_dead() {
    // Decision 1 renames the route and deliberately adds no alias. Both old
    // paths must fall through to the plain-text router fallback; a path that
    // reached the verbatim handler would answer 200 instead (the fake holds
    // FAKE_VAULT_HASH and the seeded project tag).
    let (backend, router) = fake_router();
    for path in [
        "/api/vault".to_string(),
        format!("/api/vault/{FAKE_VAULT_HASH}"),
    ] {
        let url = format!("{path}?tag={PROJECT_TAG}");
        let response = get(router.clone(), &url).await;
        assert_eq!(
            response.status,
            404,
            "the old route must stay dead: {url}: {}",
            response.body_string()
        );
        assert_eq!(
            response.body_string(),
            "Not Found",
            "the old route answers the router fallback, not a handler: {url}"
        );
    }
    assert!(
        backend.calls().is_empty(),
        "no old-path request may reach the vault port: {:?}",
        backend.calls()
    );
}

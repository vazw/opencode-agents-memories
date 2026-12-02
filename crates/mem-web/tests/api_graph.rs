//! Step 2 RED / Step 6 GREEN: fake-backed HTTP contract tests for
//! `GET /api/graph?tag=...`

mod common;

use common::fakes::{PROJECT_HASH, PROJECT_TAG, assert_no_port_calls, fake_services};
use common::{api_request, app_state_with_api};
use mem_core::scope::Scope;
use mem_web::api::ports::{MemoryPort, MemoryRow, ShardRef};
use mem_web::server::build_router;
use mem_web::web_auth::WebAuth;
use serde_json::json;
use std::sync::Arc;

const API_TOKEN: &str = "test-token";
const USER_ID: &str = "probe@example.invalid";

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

fn graph_row(
    id: &str,
    container_tag: &str,
    created_at: i64,
    memory_type: Option<&str>,
) -> MemoryRow {
    MemoryRow {
        id: id.to_string(),
        content: format!("content-{id}"),
        container_tag: container_tag.to_string(),
        tags: None,
        memory_type: memory_type.map(str::to_string),
        created_at,
        updated_at: Some(created_at),
        metadata: None,
        session_id: None,
        display_name: Some("demo".to_string()),
        user_name: None,
        user_email: None,
        project_path: Some("/tmp/probe".to_string()),
        project_name: Some("demo".to_string()),
        git_repo_url: None,
        is_pinned: false,
        has_tags_vector: false,
    }
}

#[tokio::test]
async fn test_graph_rejects_missing_repeated_blank_invalid_and_user_scope_tags() {
    let (backend, router) = router_with_fakes();
    for (label, uri) in [
        ("missing", "/api/graph"),
        ("repeated", "/api/graph?tag=a&tag=b"),
        (
            "repeated-valid",
            "/api/graph?tag=mem_project_c1c2c3d4e5f67890&tag=mem_project_c1c2c3d4e5f67890",
        ),
        (
            "repeated-valid-then-invalid",
            "/api/graph?tag=mem_project_c1c2c3d4e5f67890&tag=bad",
        ),
        ("blank", "/api/graph?tag=%20"),
        ("invalid", "/api/graph?tag=bad"),
        ("user-scope", "/api/graph?tag=mem_user_c1c2c3d4e5f67890"),
    ] {
        let response = api_request(router.clone(), "GET", uri, Some(API_TOKEN), None).await;
        assert_eq!(
            response.status,
            400,
            "{label}: expected 400, got {}: {}",
            response.status,
            response.body_string()
        );
        let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
        assert_eq!(body["success"], false, "{label}");
        assert_eq!(body["error"], "Invalid container tag", "{label}");
        assert!(body.get("data").is_none(), "{label}: no data on rejection");
        assert_no_port_calls(&backend);
    }
}

#[tokio::test]
async fn test_graph_verify_refusal_answers_409_before_projection() {
    let (backend, router) = router_with_fakes();
    backend.set_verify_refusal(true);
    let response = api_request(
        router,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(
        response.status,
        409,
        "expected 409, got {}: {}",
        response.status,
        response.body_string()
    );
    assert!(
        backend.projection_calls().is_empty(),
        "verify refusal must happen before projection: {:?}",
        backend.projection_calls()
    );
}

#[tokio::test]
async fn test_graph_unknown_valid_project_tag_is_empty_200() {
    let (_backend, router) = router_with_fakes();
    let unknown = "mem_project_0000000000000001";
    let response = api_request(
        router,
        "GET",
        &format!("/api/graph?tag={unknown}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(
        response.status,
        200,
        "expected 200, got {}: {}",
        response.status,
        response.body_string()
    );
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["success"], true);
    for key in ["facts", "decisions", "other"] {
        assert_eq!(body["data"][key]["total"], 0, "{key} total");
        assert_eq!(body["data"][key]["leaves"], json!([]), "{key} leaves");
    }
}

#[tokio::test]
async fn test_graph_plus_n_is_total_minus_globally_shown() {
    let (backend, router) = router_with_fakes();
    // shard 1 ahead of shard 0 in input order
    backend.seed_shard(ShardRef {
        scope: Scope::Project,
        scope_hash: PROJECT_HASH.to_string(),
        shard_index: 1,
        db_path: std::path::PathBuf::from("/tmp/fake-project-1.db"),
        shard_id: Some(3),
        vector_count: 0,
        is_active: false,
    });

    // shard 0 facts: 30 down to 19 (12 rows)
    for (i, ts) in (19i64..=30i64).rev().enumerate() {
        backend.seed_memory_in_shard(
            PROJECT_HASH,
            0,
            graph_row(&format!("s0-{i}"), PROJECT_TAG, ts, Some("fact")),
        );
    }
    // shard 1 facts: 40,39,38, 18 down to 10 (12 rows)
    for (i, ts) in [40i64, 39, 38, 18, 17, 16, 15, 14, 13, 12, 11, 10]
        .into_iter()
        .enumerate()
    {
        backend.seed_memory_in_shard(
            PROJECT_HASH,
            1,
            graph_row(&format!("s1-{i}"), PROJECT_TAG, ts, Some("fact")),
        );
    }

    let response = api_request(
        router,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    let facts = &body["data"]["facts"];
    assert_eq!(facts["total"], 24, "total across both shards");
    let leaves = facts["leaves"].as_array().expect("leaves array");
    assert_eq!(leaves.len(), 10, "globally shown 10");
    // +N = total - shown = 14 (mutant sum gives 4)
    let plus_n = facts["total"].as_u64().unwrap() - leaves.len() as u64;
    assert_eq!(plus_n, 14, "+N must be total-minus-globally-shown");
    // verify global top 10 shape: 40,39,38 from shard1, 30..24 from shard0
    let created: Vec<i64> = leaves
        .iter()
        .map(|l| l["createdAt"].as_i64().unwrap())
        .collect();
    assert_eq!(created, vec![40, 39, 38, 30, 29, 28, 27, 26, 25, 24]);
}

#[tokio::test]
async fn test_graph_equal_timestamp_tie_orders_by_id_then_shard_index() {
    let (backend, router) = router_with_fakes();
    // seed_shard prepends so input is [1, 0]
    backend.seed_shard(ShardRef {
        scope: Scope::Project,
        scope_hash: PROJECT_HASH.to_string(),
        shard_index: 1,
        db_path: std::path::PathBuf::from("/tmp/fake-project-1.db"),
        shard_id: Some(3),
        vector_count: 0,
        is_active: false,
    });
    let t = 1_000i64;
    // identical (id, created_at) across two shards
    backend.seed_memory_in_shard(
        PROJECT_HASH,
        0,
        graph_row("dup", PROJECT_TAG, t, Some("fact")),
    );
    backend.seed_memory_in_shard(
        PROJECT_HASH,
        1,
        graph_row("dup", PROJECT_TAG, t, Some("fact")),
    );
    // ids "a" and "b" at same T: id ASC means a before b
    backend.seed_memory_in_shard(
        PROJECT_HASH,
        0,
        graph_row("b", PROJECT_TAG, t, Some("fact")),
    );
    backend.seed_memory_in_shard(
        PROJECT_HASH,
        0,
        graph_row("a", PROJECT_TAG, t, Some("fact")),
    );

    let response = api_request(
        router,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    let leaves = body["data"]["facts"]["leaves"].as_array().unwrap();
    let got: Vec<(String, i64)> = leaves
        .iter()
        .map(|l| {
            (
                l["id"].as_str().unwrap().to_string(),
                l["shardIndex"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("a".to_string(), 0),
            ("b".to_string(), 0),
            ("dup".to_string(), 0),
            ("dup".to_string(), 1),
        ],
        "created_at DESC, id ASC, shard_index ASC"
    );
}

#[tokio::test]
async fn test_graph_empty_fact_and_decision_spokes_present_zero() {
    let (backend, router) = router_with_fakes();
    // seed only other-type rows
    let shard = backend.project_shard();
    backend
        .delete_memory(&shard, common::fakes::MEMORY_ID)
        .await
        .expect("remove seeded project memory");
    backend.seed_memory(&shard, graph_row("o1", PROJECT_TAG, 1000, Some("workflow")));
    let response = api_request(
        router,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["data"]["facts"]["total"], 0);
    assert_eq!(body["data"]["facts"]["leaves"], json!([]));
    assert_eq!(body["data"]["decisions"]["total"], 0);
    assert_eq!(body["data"]["decisions"]["leaves"], json!([]));
    assert_eq!(body["data"]["other"]["total"], 1);
}

#[tokio::test]
async fn test_graph_missing_shard_fails_closed_503_no_partial() {
    let (backend, router) = router_with_fakes();
    backend.seed_shard(ShardRef {
        scope: Scope::Project,
        scope_hash: PROJECT_HASH.to_string(),
        shard_index: 1,
        db_path: std::path::PathBuf::from("/tmp/fake-project-1-missing.db"),
        shard_id: Some(3),
        vector_count: 0,
        is_active: false,
    });
    let shard = backend.project_shard();
    backend.seed_memory(&shard, graph_row("ok1", PROJECT_TAG, 1000, Some("fact")));
    backend.set_projection_shard_missing(PROJECT_HASH, 1);

    let response = api_request(
        router,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(
        response.status,
        503,
        "expected 503, got {}: {}",
        response.status,
        response.body_string()
    );
    let body: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    assert!(
        body.get("data").is_none() || body["data"].is_null(),
        "no partial data on 503"
    );
    assert_eq!(body["success"], false);
}

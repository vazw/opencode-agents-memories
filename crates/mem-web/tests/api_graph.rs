//! Step 6 RED / GREEN: the whole-store graph payload contract on the fake
//! backend.

mod common;

use common::fakes::{FakeBackend, PROJECT_HASH, PROJECT_TAG, fake_services, memory_row};
use common::{api_request, app_state_with_api};
use mem_web::api::dto::GraphMapDto;
use mem_web::api::ports::{MemoryRow, ShardRef};
use mem_web::server::build_router;
use mem_web::web_auth::WebAuth;
use serde_json::Value;
use std::sync::Arc;

const API_TOKEN: &str = "test-token";
const USER_ID: &str = "probe@example.invalid";

fn router_with_fakes() -> (Arc<FakeBackend>, axum::Router) {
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

/// Adds a second shard of the project scope with the given `shard_index`.
fn extra_shard(backend: &FakeBackend, shard_index: u32) -> ShardRef {
    let mut shard = backend.project_shard();
    shard.shard_index = shard_index;
    shard.db_path =
        std::path::PathBuf::from(format!("/tmp/fake-{}-{shard_index}.db", shard.scope_hash));
    backend.seed_shard(shard.clone());
    shard
}

fn snapshot_calls(backend: &FakeBackend) -> usize {
    backend
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("graph_snapshot:"))
        .count()
}

async fn graph_body(router: axum::Router) -> Value {
    let response = api_request(router, "GET", "/api/graph", Some(API_TOKEN), None).await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: Value = serde_json::from_slice(&response.body).expect("json");
    body["data"].clone()
}

fn node_for<'a>(data: &'a Value, id: &str) -> &'a Value {
    data["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .find(|node| node[0] == id)
        .unwrap_or_else(|| panic!("node {id} missing"))
}

fn seeded(id: &str, content: &str, updated_at: i64) -> MemoryRow {
    let mut row = memory_row(id, PROJECT_TAG);
    row.content = content.to_string();
    row.updated_at = Some(updated_at);
    row
}

#[test]
fn test_graph_node_tuple_order_is_the_wire_contract() {
    let dto = GraphMapDto {
        version: "0123456789ab".to_string(),
        nodes: vec![(
            "mem1".to_string(),
            10.5f32,
            20.25f32,
            3u32,
            4u32,
            1u8,
            5u32,
            "excerpt".to_string(),
        )],
        projects: vec![],
        types: vec![],
        edges: vec![],
        tag_edges: vec![],
    };
    let value = serde_json::to_value(&dto).expect("json");
    let node = value["nodes"][0].as_array().expect("a tuple");
    assert_eq!(node.len(), 8, "the node is an 8-element tuple: {node:?}");
    assert!(node[0].is_string());
    assert!(node[1].is_number());
    assert!(node[2].is_number());
    assert!(node[3].is_u64(), "projectIdx is an integer");
    assert!(node[4].is_u64(), "typeIdx is an integer");
    assert!(node[5].is_u64(), "pinned is 0/1");
    assert!(node[6].is_u64(), "degree is an integer");
    assert!(node[7].is_string());
}

#[tokio::test]
async fn test_graph_dedupes_by_id_keeping_the_lowest_shard_index() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    backend.seed_memory(&shard0, seeded("dup", "FIRST content", 1_000));
    let shard1 = extra_shard(&backend, 1);
    backend.seed_memory(&shard1, seeded("dup", "LAST content", 9_000));
    backend.seed_memory(&shard0, seeded("solo", "solo content", 2_000));

    let data = graph_body(router).await;
    let ids: Vec<String> = data["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| node[0].as_str().expect("id").to_string())
        .collect();
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(ids.len(), unique.len(), "nodes are deduped by id: {ids:?}");
    let dup = node_for(&data, "dup");
    assert!(
        dup[7].as_str().expect("excerpt").starts_with("FIRST"),
        "the lowest shard_index copy survives, got {dup:?}"
    );
}

#[tokio::test]
async fn test_graph_output_is_independent_of_shard_order() {
    let (forward, forward_router) = router_with_fakes();
    let shard0 = forward.project_shard();
    forward.seed_memory(&shard0, seeded("dup", "FIRST content", 1_000));
    let shard1 = extra_shard(&forward, 1);
    forward.seed_memory(&shard1, seeded("dup", "LAST content", 9_000));
    forward.seed_memory(&shard0, seeded("solo", "solo content", 2_000));

    let (reversed, reversed_router) = router_with_fakes();
    let shard0 = reversed.project_shard();
    reversed.seed_memory(&shard0, seeded("dup", "FIRST content", 1_000));
    let shard1 = extra_shard(&reversed, 1);
    reversed.seed_memory(&shard1, seeded("dup", "LAST content", 9_000));
    reversed.seed_memory(&shard0, seeded("solo", "solo content", 2_000));
    reversed.set_shards_reversed(true);

    let forward_data = graph_body(forward_router).await;
    let reversed_data = graph_body(reversed_router).await;
    assert_eq!(
        forward_data["nodes"], reversed_data["nodes"],
        "node order and content must not depend on shards() order"
    );
    assert!(
        node_for(&reversed_data, "dup")[7]
            .as_str()
            .expect("excerpt")
            .starts_with("FIRST")
    );
}

#[tokio::test]
async fn test_graph_payload_is_cached_until_the_store_changes() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    backend.seed_memory(&shard0, seeded("mem_a", "content a", 1_000));

    let _ = graph_body(router.clone()).await;
    let cold = snapshot_calls(&backend);
    assert!(cold > 0, "the first request computes");
    let _ = graph_body(router.clone()).await;
    assert_eq!(
        snapshot_calls(&backend),
        cold,
        "the second request is a cache hit: no snapshot read"
    );

    // A rewrite changes max(updated_at) but not the row count.
    backend.set_memory_updated_at(PROJECT_HASH, 0, "mem_a", 9_999_999_999_999);
    let _ = graph_body(router).await;
    assert_eq!(
        snapshot_calls(&backend),
        cold * 2,
        "a changed fingerprint invalidates the cache even when the count is unchanged"
    );
}

#[tokio::test]
async fn test_graph_version_changes_on_a_new_capture() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    backend.seed_memory(&shard0, seeded("mem_a", "content a", 1_000));
    let first = graph_body(router.clone()).await["version"]
        .as_str()
        .expect("version")
        .to_string();
    assert_eq!(first.len(), 12, "12 lowercase hex chars");
    assert!(
        first
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );

    backend.seed_memory(&shard0, seeded("mem_b", "content b", 2_000));
    let second = graph_body(router).await["version"]
        .as_str()
        .expect("version")
        .to_string();
    assert_ne!(first, second, "a new capture changes the version");
}

#[tokio::test]
async fn test_graph_single_flight_computes_once() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    backend.seed_memory(&shard0, seeded("mem_a", "content a", 1_000));

    let (first, second) = tokio::join!(
        api_request(router.clone(), "GET", "/api/graph", Some(API_TOKEN), None),
        api_request(router.clone(), "GET", "/api/graph", Some(API_TOKEN), None),
    );
    assert_eq!(first.status, 200, "{}", first.body_string());
    assert_eq!(second.status, 200, "{}", second.body_string());
    assert_eq!(
        snapshot_calls(&backend),
        2,
        "two cold requests on one AppState compute once (two fixture shards)"
    );
}

#[tokio::test]
async fn test_graph_missing_shard_fails_closed_503_no_partial() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    backend.seed_memory(&shard0, seeded("mem_a", "content a", 1_000));
    let _shard1 = extra_shard(&backend, 1);
    backend.set_graph_shard_missing(PROJECT_HASH, 1);

    let response = api_request(router, "GET", "/api/graph", Some(API_TOKEN), None).await;
    assert_eq!(response.status, 503, "{}", response.body_string());
    let body: Value = serde_json::from_slice(&response.body).expect("json");
    assert!(
        body["data"].get("nodes").is_none(),
        "no partial payload: {body:?}"
    );
    assert!(
        body["data"].get("edges").is_none(),
        "no partial payload: {body:?}"
    );
}

#[tokio::test]
async fn test_graph_excerpt_is_96_chars_multibyte() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    let content = "é".repeat(200);
    backend.seed_memory(&shard0, seeded("mem_a", &content, 1_000));

    let data = graph_body(router).await;
    let excerpt = node_for(&data, "mem_a")[7].as_str().expect("excerpt");
    assert_eq!(excerpt.chars().count(), 96);
    assert!(excerpt.chars().all(|c| c == 'é'), "valid UTF-8 chars");
    assert!(
        data.get("content").is_none(),
        "no other content field on the wire"
    );
}

#[tokio::test]
async fn test_graph_tag_layer_is_a_chain_not_a_clique() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    for id in ["a", "b", "c", "d"] {
        let mut row = memory_row(id, PROJECT_TAG);
        row.tags = Some("rust".to_string());
        backend.seed_memory(&shard0, row);
    }

    let data = graph_body(router).await;
    let tag_edges: Vec<u32> = data["tagEdges"]
        .as_array()
        .expect("tagEdges")
        .iter()
        .map(|value| value.as_u64().expect("index") as u32)
        .collect();
    assert_eq!(tag_edges, vec![0, 1, 1, 2, 2, 3], "a chain, never a clique");
}

#[tokio::test]
async fn test_graph_project_filter_index_is_stable() {
    let (backend, router) = router_with_fakes();
    let shard0 = backend.project_shard();
    backend.seed_memory(&shard0, memory_row("a", "tag-z"));
    backend.seed_memory(&shard0, memory_row("b", "tag-a"));
    backend.seed_memory(&shard0, memory_row("c", "tag-m"));
    backend.seed_memory(&shard0, memory_row("d", "tag-a"));

    let data = graph_body(router).await;
    let tags: Vec<String> = data["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .map(|project| project["tag"].as_str().expect("tag").to_string())
        .collect();
    assert!(
        tags.windows(2).all(|pair| pair[0] < pair[1]),
        "projects are sorted by tag: {tags:?}"
    );
    for tag in ["tag-a", "tag-m", "tag-z"] {
        assert!(tags.contains(&tag.to_string()), "missing project {tag}");
    }

    let a = node_for(&data, "a");
    let project_index = a[3].as_u64().expect("projectIdx") as usize;
    assert_eq!(
        data["projects"][project_index]["tag"], "tag-z",
        "each node's projectIdx resolves to its project"
    );
    let tag_a = data["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["tag"] == "tag-a")
        .expect("tag-a project");
    assert_eq!(tag_a["count"].as_u64(), Some(2), "counts are exact");
}

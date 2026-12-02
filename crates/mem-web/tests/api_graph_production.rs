//! Step 2 RED / Step 7 GREEN: real `ProductionMemory` graph tests.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::real_store::{DIMENSIONS, fresh_manager, production_router};
use common::{api_request, temp_dir_unique};
use mem_core::scope::Scope;
use mem_embed::embedder::EmbedTask;
use mem_store::config::StoreConfig;
use mem_store::connection::ConnectionManager;
use mem_store::db::TursoConnectFactory;
use mem_store::platform::{Platform, SystemProcessProbe};
use mem_store::shard_manager::{ShardInfo, ShardManager};
use mem_store::vector::{self, MemoryInsert};
use mem_web::api::ports::{EmbedPort, PortError};
use serde_json::{Value, json};

const API_TOKEN: &str = "test-token";
const PROJECT_HASH: &str = "a1b2c3d4e5f67890";
const PROJECT_TAG: &str = "opencode_project_a1b2c3d4e5f67890";

struct FixedEmbedder {
    dimensions: usize,
}

#[async_trait]
impl EmbedPort for FixedEmbedder {
    async fn warmup(&self) -> Result<(), PortError> {
        Ok(())
    }
    async fn embed(&self, _text: &str, _task: EmbedTask) -> Result<Vec<f32>, PortError> {
        Ok(vec![1.0; self.dimensions])
    }
}

struct RealStore {
    config: StoreConfig,
    manager: ShardManager,
    project_shards: Vec<ShardInfo>,
}

fn cleanup(store: &RealStore) {
    let _ = std::fs::remove_dir_all(&store.config.storage_path);
}

async fn real_store(label: &str) -> RealStore {
    let storage = temp_dir_unique(label);
    let config = StoreConfig {
        storage_path: storage,
        embedding_dimensions: DIMENSIONS as u32,
        embedding_model: common::real_store::MODEL.to_string(),
        max_vectors_per_shard: 1000,
        container_tag_prefix: "opencode".to_string(),
        database_encryption_enabled: false,
        database_encryption_cipher: "aes256gcm".to_string(),
        database_encryption_key: None,
        allow_unguarded_open: false,
    };
    let connections = Arc::new(ConnectionManager::new(
        config.storage_path.clone(),
        config.clone(),
        Platform::current(),
        Arc::new(TursoConnectFactory),
    ));
    let manager = ShardManager::new(
        config.storage_path.clone(),
        config.clone(),
        connections,
        Arc::new(SystemProcessProbe),
        Some(common::real_store::identity_for(&config)),
    );
    let shard0 = manager
        .create_shard(Scope::Project, PROJECT_HASH, 0)
        .await
        .expect("shard 0");
    manager
        .mark_shard_read_only(shard0.id)
        .await
        .expect("retire shard 0");
    let shard1 = manager
        .create_shard(Scope::Project, PROJECT_HASH, 1)
        .await
        .expect("shard 1");
    RealStore {
        config,
        manager,
        project_shards: vec![shard0, shard1],
    }
}

async fn insert_row(
    manager: &ShardManager,
    shard: &ShardInfo,
    id: &str,
    content: &str,
    tag: &str,
    memory_type: Option<&str>,
    created_at: i64,
) {
    let db = manager
        .open_shard(&shard.db_path)
        .await
        .expect("open shard");
    let row = MemoryInsert {
        id: id.to_string(),
        content: content.to_string(),
        vector: vec![1.0, 0.0, 0.0, 0.0],
        tags_vector: None,
        container_tag: tag.to_string(),
        tags: None,
        memory_type: memory_type.map(str::to_string),
        created_at,
        updated_at: created_at,
        metadata: None,
        session_id: None,
        display_name: Some("demo".to_string()),
        user_name: None,
        user_email: None,
        project_path: Some("/tmp/probe".to_string()),
        project_name: Some("demo".to_string()),
        git_repo_url: None,
        source_prompt_created_at: None,
    };
    vector::insert_vector(db.as_ref(), &row)
        .await
        .expect("insert");
}

async fn set_pinned(manager: &ShardManager, shard: &ShardInfo, id: &str) {
    let db = manager
        .open_shard(&shard.db_path)
        .await
        .expect("open shard");
    db.execute(
        "UPDATE memories SET is_pinned = 1 WHERE id = ?1",
        vec![mem_store::db::Value::Text(id.to_string())],
    )
    .await
    .expect("pin");
}

async fn set_type_raw(
    manager: &ShardManager,
    shard: &ShardInfo,
    id: &str,
    memory_type: Option<&str>,
) {
    let db = manager
        .open_shard(&shard.db_path)
        .await
        .expect("open shard");
    let value = match memory_type {
        Some(t) => mem_store::db::Value::Text(t.to_string()),
        None => mem_store::db::Value::Null,
    };
    db.execute(
        "UPDATE memories SET type = ?1 WHERE id = ?2",
        vec![value, mem_store::db::Value::Text(id.to_string())],
    )
    .await
    .expect("set type");
}

fn router(store: &RealStore) -> axum::Router {
    production_router(
        &store.config,
        store.manager.clone(),
        Arc::new(FixedEmbedder {
            dimensions: DIMENSIONS,
        }),
        API_TOKEN,
    )
}

#[tokio::test]
async fn test_graph_missing_registered_shard_answers_503_and_stays_absent() {
    let store = real_store("graph-prod-missing").await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "f1",
        "fact",
        PROJECT_TAG,
        Some("fact"),
        1000,
    )
    .await;
    let cached = router(&store);
    let control = api_request(
        cached,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    // control may be 200 or 404 at Step 2 depending on route; record in ledger.
    // Step 7 requires 503 after deletion and file absent.
    std::fs::remove_file(&store.project_shards[1].db_path).expect("remove shard 1");
    let fresh = production_router(
        &store.config,
        fresh_manager(&store.config),
        Arc::new(FixedEmbedder {
            dimensions: DIMENSIONS,
        }),
        API_TOKEN,
    );
    let response = api_request(
        fresh,
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(
        response.status,
        503,
        "expected 503, got {}: {} (control was {})",
        response.status,
        response.body_string(),
        control.status
    );
    let body: Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["success"], false);
    assert!(
        !store.project_shards[1].db_path.exists(),
        "deleted shard file must stay absent"
    );
    cleanup(&store);
}

#[tokio::test]
async fn test_graph_production_two_shard_merge_matches_oracle() {
    let store = real_store("graph-prod-merge").await;
    let t = 2_000i64;
    // shard 0: fact, decision, other(NULL), other(''), pinned older
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "s0-f1",
        "fact one",
        PROJECT_TAG,
        Some("fact"),
        t,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "s0-d1",
        "decision one",
        PROJECT_TAG,
        Some("decision"),
        t,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "s0-o1",
        "other null",
        PROJECT_TAG,
        Some("note"),
        t,
    )
    .await;
    set_type_raw(&store.manager, &store.project_shards[0], "s0-o1", None).await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "s0-o2",
        "other empty",
        PROJECT_TAG,
        Some("note"),
        t,
    )
    .await;
    set_type_raw(&store.manager, &store.project_shards[0], "s0-o2", Some("")).await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "s0-old",
        "old pinned",
        PROJECT_TAG,
        Some("fact"),
        100,
    )
    .await;
    set_pinned(&store.manager, &store.project_shards[0], "s0-old").await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "s0-new",
        "new unpinned",
        PROJECT_TAG,
        Some("fact"),
        300,
    )
    .await;

    // shard 1: overlapping id "dup" at same timestamp, plus another fact
    insert_row(
        &store.manager,
        &store.project_shards[1],
        "dup",
        "dup from s1",
        PROJECT_TAG,
        Some("fact"),
        t,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "dup",
        "dup from s0",
        PROJECT_TAG,
        Some("fact"),
        t,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[1],
        "s1-f2",
        "fact two",
        PROJECT_TAG,
        Some("fact"),
        t - 1,
    )
    .await;

    let response = api_request(
        router(&store),
        "GET",
        &format!("/api/graph?tag={PROJECT_TAG}"),
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["success"], true);

    // Oracle: merge by (created_at DESC, id ASC, shard_index ASC), top 10 per bucket.
    // facts: s0-new(300,idx0), dup(2000,idx0), dup(2000,idx1), s0-f1(2000,idx0), s1-f2(1999,idx1), s0-old(100,idx0)
    // Wait - need to be careful ordering: created_at DESC first, then id ASC, then shard_index ASC.
    // s0-new: 300
    // dup@0: 2000, id "dup"
    // dup@1: 2000, id "dup"
    // s0-f1: 2000, id "s0-f1"
    // s1-f2: 1999
    // s0-old: 100
    // Sort by created_at DESC: 2000s, 1999, 300, 100
    // Among 2000s: id ASC => dup, dup, s0-f1; for equal (id,created_at) shard_index ASC => dup@0, dup@1
    let expected_facts = json!({
        "total": 6,
        "leaves": [
            {"id":"dup","shardIndex":0,"createdAt":2000,"label":"dup from s0"},
            {"id":"dup","shardIndex":1,"createdAt":2000,"label":"dup from s1"},
            {"id":"s0-f1","shardIndex":0,"createdAt":2000,"label":"fact one"},
            {"id":"s1-f2","shardIndex":1,"createdAt":1999,"label":"fact two"},
            {"id":"s0-new","shardIndex":0,"createdAt":300,"label":"new unpinned"},
            {"id":"s0-old","shardIndex":0,"createdAt":100,"label":"old pinned"}
        ]
    });
    let expected_decisions = json!({
        "total": 1,
        "leaves": [
            {"id":"s0-d1","shardIndex":0,"createdAt":2000,"label":"decision one"}
        ]
    });
    let expected_other = json!({
        "total": 2,
        "leaves": [
            {"id":"s0-o1","shardIndex":0,"createdAt":2000,"label":"other null"},
            {"id":"s0-o2","shardIndex":0,"createdAt":2000,"label":"other empty"}
        ]
    });
    assert_eq!(body["data"]["facts"], expected_facts, "facts oracle");
    assert_eq!(
        body["data"]["decisions"], expected_decisions,
        "decisions oracle"
    );
    assert_eq!(body["data"]["other"], expected_other, "other oracle");
    cleanup(&store);
}

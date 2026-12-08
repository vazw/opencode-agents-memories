//! Step 7 GREEN: real `ProductionMemory` graph tests on real shard files.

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

/// ponytail: `temp_dir_unique` returns a bare `PathBuf` with no `Drop`, so this
/// still leaks its tree when a test panics before the call. Upgrade when a
/// wave makes `temp_dir_unique` return a `TempDir`.
fn cleanup(store: &RealStore) {
    let _ = std::fs::remove_dir_all(&store.config.storage_path);
}

async fn store_with(label: &str, shard_count: usize) -> RealStore {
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
    // Only one shard may be active per (scope, hash): retire each shard before
    // creating the next, as the live store does. Reads are unaffected.
    let mut project_shards = Vec::with_capacity(shard_count);
    for index in 0..shard_count {
        let shard = manager
            .create_shard(Scope::Project, PROJECT_HASH, index as u32)
            .await
            .expect("create shard");
        if index + 1 < shard_count {
            manager
                .mark_shard_read_only(shard.id)
                .await
                .expect("retire shard");
        }
        project_shards.push(shard);
    }
    RealStore {
        config,
        manager,
        project_shards,
    }
}

/// The two-shard fixture: shard 0 is retired, as the live store's older
/// project shards are, so dedupe is exercised against a read-only shard.
async fn real_store(label: &str) -> RealStore {
    store_with(label, 2).await
}

/// A 768-wide, non-zero, id-derived vector (the snapshot keeps only that
/// width, so a short fixture vector would be skipped silently).
fn vector_for(id: &str) -> Vec<f32> {
    let mut vector = vec![0.0f32; DIMENSIONS];
    let seed = id.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let first = (seed as usize) % DIMENSIONS;
    vector[first] = 1.0;
    vector[(first + 1) % DIMENSIONS] = 0.5;
    vector
}

#[allow(clippy::too_many_arguments)]
async fn insert_row(
    manager: &ShardManager,
    shard: &ShardInfo,
    id: &str,
    content: &str,
    tags: Option<&str>,
    memory_type: &str,
    created_at: i64,
) {
    let db = manager
        .open_shard(&shard.db_path)
        .await
        .expect("open shard");
    let row = MemoryInsert {
        id: id.to_string(),
        content: content.to_string(),
        vector: vector_for(id),
        tags_vector: None,
        container_tag: PROJECT_TAG.to_string(),
        tags: tags.map(str::to_string),
        memory_type: Some(memory_type.to_string()),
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

async fn graph_data(router: axum::Router) -> Value {
    let response = api_request(router, "GET", "/api/graph", Some(API_TOKEN), None).await;
    assert_eq!(response.status, 200, "{}", response.body_string());
    let body: Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["success"], json!(true), "{body}");
    body["data"].clone()
}

#[tokio::test]
async fn test_graph_production_payload_matches_the_store() {
    let store = real_store("graph-prod-shape").await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "a",
        "alpha fact",
        Some("rust,shared"),
        "fact",
        1_000,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "b",
        "beta note",
        Some("rust"),
        "note",
        2_000,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "dup",
        "dup from shard zero",
        None,
        "fact",
        2_000,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[1],
        "dup",
        "dup from shard one",
        None,
        "fact",
        9_000,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[1],
        "c",
        "gamma",
        Some("shared"),
        "decision",
        3_000,
    )
    .await;

    let data = graph_data(router(&store)).await;
    let version = data["version"].as_str().expect("version");
    assert_eq!(version.len(), 12, "12 hex chars: {version}");
    assert!(version.chars().all(|c| c.is_ascii_hexdigit()));

    let ids: Vec<&str> = data["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| node[0].as_str().expect("node id"))
        .collect();
    assert_eq!(ids, vec!["a", "b", "c", "dup"], "sorted, deduped node ids");

    let dup = data["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|node| node[0] == "dup")
        .expect("dup node");
    assert!(
        dup[7]
            .as_str()
            .expect("excerpt")
            .starts_with("dup from shard zero"),
        "the lowest shard_index copy survives: {dup:?}"
    );
    for index in 3..=6 {
        assert!(dup[index].is_u64(), "node[{index}] is an integer: {dup:?}");
    }

    let edges = data["edges"].as_array().expect("edges");
    assert_eq!(edges.len() % 2, 0, "flat even-length edge pairs");
    assert_eq!(
        data["tagEdges"],
        json!([0, 1, 0, 2]),
        "per-tag chains: rust -> (a,b), shared -> (a,c)"
    );
    assert_eq!(
        data["types"],
        json!(["decision", "fact", "note"]),
        "sorted type space"
    );
    assert_eq!(data["projects"][0]["tag"], PROJECT_TAG);
    assert_eq!(data["projects"][0]["count"], json!(4), "exact count");
    for node in data["nodes"].as_array().expect("nodes") {
        assert_eq!(node[3], json!(0), "the single project index resolves");
    }
    cleanup(&store);
}

#[tokio::test]
async fn test_graph_missing_registered_shard_answers_503_and_stays_absent() {
    let store = real_store("graph-prod-missing").await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "f1",
        "fact",
        None,
        "fact",
        1_000,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[1],
        "f2",
        "fact two",
        None,
        "fact",
        2_000,
    )
    .await;

    // Control: both registered shards are readable.
    let control = api_request(router(&store), "GET", "/api/graph", Some(API_TOKEN), None).await;
    assert_eq!(control.status, 200, "{}", control.body_string());

    std::fs::remove_file(&store.project_shards[1].db_path).expect("remove shard 1");
    let fresh = production_router(
        &store.config,
        fresh_manager(&store.config),
        Arc::new(FixedEmbedder {
            dimensions: DIMENSIONS,
        }),
        API_TOKEN,
    );
    let response = api_request(fresh, "GET", "/api/graph", Some(API_TOKEN), None).await;
    assert_eq!(
        response.status,
        503,
        "a missing registered shard fails closed: {}",
        response.body_string()
    );
    let body: Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(body["success"], json!(false));
    assert!(
        body["data"].get("nodes").is_none(),
        "no partial payload: {body}"
    );
    assert!(
        !store.project_shards[1].db_path.exists(),
        "the deleted shard file must stay absent (never recreated)"
    );
    cleanup(&store);
}

// ---------------------------------------------------------------------------
// AC6 budget measurement (Step 11) — `#[ignore]`; run with `--release`.
//
// The live store cannot be read (task constraint), so N comes from a synthetic
// fixture driven through the same handler: N = 6,151 exactly and dim = 768
// exactly, so the O(N^2 * dim) kNN cost is faithfully exercised. The id and
// excerpt lengths, the 17 project tags and the 247 memory types are generated
// to the live measured distribution; the live E/T are substituted
// arithmetically for the band comparison because a synthetic tag density
// cannot reproduce them. The only unmodelled input is real content entropy,
// which can only increase the true payload.
// ---------------------------------------------------------------------------

const BUDGET_NODES: usize = 6_151;
const BUDGET_SHARDS: usize = 7;
/// The live store's measured kNN edge count and tag-chain count.
const LIVE_EDGES: usize = 36_582;
const LIVE_TAG_EDGES: usize = 21_159;
/// `projects` (17) + `types` (247) + the version and the JSON keys.
const NON_NODE_BYTES: usize = 10_050;
const PAYLOAD_BAND: std::ops::RangeInclusive<usize> = 1_804_000..=1_847_308;
const PAYLOAD_HARD_GATE: usize = 2_000_000;

/// The three measured live id shapes: 5,072 × 77 B, 893 × 27 B, 186 × 50 B.
fn budget_id(index: usize) -> String {
    match index {
        0..5_072 => format!("auto-capture-{index:064x}"),
        5_072..5_965 => format!("mem_{index:023x}"),
        _ => format!("episodic-decision-{index:032x}"),
    }
}

/// Exactly 96 characters (the excerpt length) with a realistic escape mix
/// (`"`, `\`, newline), so serialisation is not understated.
fn budget_content(index: usize) -> String {
    let tail = format!(" #{} \"q\" \\b\n", index % 1_000);
    let pad = 96usize.saturating_sub(tail.chars().count());
    let filler: String = "lorem ipsum dolor sit amet "
        .chars()
        .cycle()
        .take(pad)
        .collect();
    format!("{filler}{tail}")
}

/// 4,866 distinct tags; four memberships per row plus a fifth on every fourth
/// row, which lands the chain-pair count near the live 21,159.
fn budget_tags(index: usize) -> String {
    let memberships = if index.is_multiple_of(4) { 5 } else { 4 };
    let mut tags: Vec<String> = (0..memberships)
        .map(|slot| format!("tag-{:04}", (index * 3 + slot * 977) % 4_866))
        .collect();
    tags.sort_unstable();
    tags.dedup();
    tags.join(",")
}

fn budget_container_tag(index: usize) -> String {
    format!(
        "opencode_project_{:016x}",
        0xa1b2_c3d4_e5f6_0000u64 + (index % 17) as u64
    )
}

fn budget_project_name(index: usize) -> String {
    format!("project-{:02}", index % 17)
}

fn budget_memory_type(index: usize) -> String {
    format!("type-{:03}", index % 247)
}

/// A clustered 768-wide non-zero vector, so kNN scores are not degenerate.
fn budget_vector(index: usize) -> Vec<f32> {
    let mut vector = vec![0.0f32; DIMENSIONS];
    let cluster = index % 50;
    vector[cluster] = 1.0;
    vector[50 + cluster] = 0.75;
    vector[100 + (index % 61)] = 0.5;
    vector[200 + (index % 7)] = 0.25;
    vector
}

async fn seed_budget_rows(store: &RealStore) {
    for shard_index in 0..BUDGET_SHARDS {
        let db = store
            .manager
            .open_shard(&store.project_shards[shard_index].db_path)
            .await
            .expect("open the budget shard");
        for index in (shard_index..BUDGET_NODES).step_by(BUDGET_SHARDS) {
            let row = MemoryInsert {
                id: budget_id(index),
                content: budget_content(index),
                vector: budget_vector(index),
                tags_vector: None,
                container_tag: budget_container_tag(index),
                tags: Some(budget_tags(index)),
                memory_type: Some(budget_memory_type(index)),
                created_at: 1_000 + index as i64,
                updated_at: 1_000 + index as i64,
                metadata: None,
                session_id: None,
                display_name: Some("demo".to_string()),
                user_name: None,
                user_email: None,
                project_path: Some("/repo/demo".to_string()),
                project_name: Some(budget_project_name(index)),
                git_repo_url: None,
                source_prompt_created_at: None,
            };
            vector::insert_vector(db.as_ref(), &row)
                .await
                .expect("insert a budget row");
        }
        let count = mem_store::shard_facts::sync_count(db.as_ref())
            .await
            .expect("count the budget shard");
        store
            .manager
            .set_vector_count(store.project_shards[shard_index].id, count)
            .await
            .expect("adopt the budget count");
    }
}

#[ignore = "AC6 measurement; run with --release"]
#[tokio::test]
async fn measure_graph_budget() {
    let store = store_with("graph-budget", BUDGET_SHARDS).await;
    seed_budget_rows(&store).await;

    // (a) cold: one AppState, cache empty by construction.
    let router = router(&store);
    // The worker count, from the same expression `graph_knn::knn_edges` uses,
    // evaluated in this process: the cold figure is meaningless without it.
    let parallelism = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    println!(
        "AC6(threads) available_parallelism={parallelism} knn_workers={} nodes={BUDGET_NODES}",
        parallelism.min(8).min(BUDGET_NODES)
    );
    let start = std::time::Instant::now();
    let cold = api_request(router.clone(), "GET", "/api/graph", Some(API_TOKEN), None).await;
    let cold_ms = start.elapsed().as_secs_f64() * 1e3;
    assert_eq!(cold.status, 200, "{}", cold.body_string());
    let payload_bytes = cold.body.len();
    // AC6(d) needs the graph the browser actually draws; dump the cold body on
    // request so the client-side measurement is taken at the real payload size.
    if let Ok(path) = std::env::var("AC6_DUMP") {
        std::fs::write(path, &cold.body).expect("dump the cold payload");
    }

    // (b) warm: two real fingerprint reads per shard plus the body copy.
    let start = std::time::Instant::now();
    let warm = api_request(router.clone(), "GET", "/api/graph", Some(API_TOKEN), None).await;
    let warm_ms = start.elapsed().as_secs_f64() * 1e3;
    assert_eq!(warm.status, 200, "{}", warm.body_string());

    let body: Value = serde_json::from_slice(&cold.body).expect("the graph answers JSON");
    let data = &body["data"];
    let nodes = data["nodes"].as_array().expect("a nodes array");
    let edge_pairs = data["edges"].as_array().expect("an edges array").len() / 2;
    let tag_pairs = data["tagEdges"].as_array().expect("a tagEdges array").len() / 2;
    let nodes_bytes = serde_json::to_vec(&data["nodes"])
        .expect("re-serialise the nodes")
        .len();
    let expected_bytes = nodes_bytes + 10 * LIVE_EDGES + 10 * LIVE_TAG_EDGES + NON_NODE_BYTES;

    println!("AC6(a) cold_ms={cold_ms:.1} budget_ms=3000");
    println!("AC6(b) warm_ms={warm_ms:.1} budget_ms=50");
    println!(
        "AC6(b) payload_bytes={payload_bytes} nodes={} edges={edge_pairs} tagEdges={tag_pairs}",
        nodes.len()
    );
    println!(
        "AC6(b) nodes_bytes={nodes_bytes} expected_bytes={expected_bytes} band={PAYLOAD_BAND:?}"
    );
    println!(
        "AC6(b) band_ok={} hard_gate_ok={}",
        PAYLOAD_BAND.contains(&expected_bytes),
        expected_bytes <= PAYLOAD_HARD_GATE
    );

    assert!(
        cold_ms <= 3_000.0,
        "cold {cold_ms:.1} ms exceeds the 3000 ms budget"
    );
    assert!(
        warm_ms <= 50.0,
        "warm {warm_ms:.1} ms exceeds the 50 ms budget"
    );
    assert!(
        expected_bytes <= PAYLOAD_HARD_GATE,
        "payload {expected_bytes} B exceeds the {PAYLOAD_HARD_GATE} B gate"
    );

    // (f) warm detail read against the warm graph.
    let first_id = nodes[0][0].as_str().expect("a node id");
    let detail_path = format!("/api/memories/{first_id}");
    let start = std::time::Instant::now();
    let detail = api_request(router, "GET", &detail_path, Some(API_TOKEN), None).await;
    let detail_ms = start.elapsed().as_secs_f64() * 1e3;
    assert_eq!(detail.status, 200, "{}", detail.body_string());
    println!("AC6(f) detail_warm_ms={detail_ms:.1} path={detail_path}");

    cleanup(&store);
}

/// A pin writes only `is_pinned`, never `updated_at`, so the graph fingerprint
/// must carry the pinned-row sum: otherwise the warm `GraphCache` answers the
/// pre-pin body and the same version.
#[tokio::test]
async fn test_graph_reflects_a_pin_after_the_cache_is_warm() {
    let store = real_store("graph-prod-pin").await;
    let storage_path = store.config.storage_path.clone();
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "mem_a",
        "content a",
        None,
        "fact",
        1_000,
    )
    .await;
    insert_row(
        &store.manager,
        &store.project_shards[0],
        "mem_b",
        "content b",
        None,
        "fact",
        2_000,
    )
    .await;
    // ONE AppState: a second `router(&store)` would start with an empty cache.
    let app = router(&store);
    let first = graph_data(app.clone()).await;
    let pinned = api_request(
        app.clone(),
        "POST",
        "/api/memories/mem_a/pin",
        Some(API_TOKEN),
        None,
    )
    .await;
    assert_eq!(pinned.status, 200, "{}", pinned.body_string());
    let body: Value = serde_json::from_slice(&pinned.body).expect("json");
    assert_eq!(body["success"], json!(true), "{body}");
    let second = graph_data(app.clone()).await;

    assert_ne!(
        first["version"], second["version"],
        "a pin must move the version"
    );
    let node = second["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|node| node[0] == json!("mem_a"))
        .expect("mem_a in nodes");
    assert_eq!(
        node[5],
        json!(1),
        "payload field 5 carries is_pinned: {node}"
    );
    cleanup(&store);
    assert!(
        !storage_path.exists(),
        "the graph pin test must not leak its temp root: {}",
        storage_path.display()
    );
}

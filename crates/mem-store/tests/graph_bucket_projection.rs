//! Step 2 RED / Step 4 GREEN: real-file Turso tests for the Memory Explorer
//! Graph per-shard bucket projection.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use mem_store::db::{
    BatchMode, BoxFuture, ConnectFactory, Db, DbHandle, ExecResult, Row, Statement, Value,
};
use mem_store::error::StoreError;
use mem_store::sql;
use mem_store::vector::{self, MemoryInsert, graph_bucket_projection};

const TAG: &str = "mem_project_c1c2c3d4e5f67890";
const OTHER_TAG: &str = "mem_project_deadbeefdeadbeef";

fn test_config(dir: &std::path::Path) -> mem_store::config::StoreConfig {
    mem_store::config::StoreConfig {
        storage_path: dir.to_path_buf(),
        embedding_dimensions: 4,
        embedding_model: "test-model".to_string(),
        max_vectors_per_shard: 1000,
        container_tag_prefix: "opencode".to_string(),
        database_encryption_enabled: false,
        database_encryption_cipher: "aes256gcm".to_string(),
        database_encryption_key: None,
        allow_unguarded_open: false,
    }
}

async fn open_db(config: &mem_store::config::StoreConfig, name: &str) -> DbHandle {
    let factory = mem_store::db::turso_connect_factory();
    let opts =
        mem_store::db::ConnectOptions::for_config(config, mem_store::platform::Platform::current());
    factory
        .connect(config.storage_path.join(name), opts)
        .await
        .expect("open test database")
}

async fn batch_write(db: &dyn Db, stmts: Vec<&str>) {
    let statements = stmts
        .iter()
        .map(|s| Statement {
            sql: s.to_string(),
            params: vec![],
        })
        .collect();
    db.batch(statements, BatchMode::Write)
        .await
        .expect("batch write");
}

async fn setup_db(label: &str) -> (std::path::PathBuf, DbHandle) {
    let dir = common::temp_dir(label);
    let config = test_config(&dir);
    let db = open_db(&config, "shard.db").await;
    batch_write(
        db.as_ref(),
        vec![sql::shard_metadata_ddl(), &sql::memories_ddl(4)],
    )
    .await;
    batch_write(
        db.as_ref(),
        vec![
            sql::MEMORY_SHARD_V2_ALTER,
            sql::MEMORY_SHARD_V2_INDEX,
            sql::MEMORY_SHARD_V2_BACKFILL,
        ],
    )
    .await;
    batch_write(db.as_ref(), vec![mem_store::shard_facts::SHARD_STATS_DDL]).await;
    batch_write(
        db.as_ref(),
        vec![mem_store::shard_retention_sql::RETENTION_STAMP_ALTER],
    )
    .await;
    batch_write(db.as_ref(), sql::memories_indexes().to_vec()).await;
    (dir, db)
}

fn insert(
    id: &str,
    content: &str,
    tag: &str,
    memory_type: Option<&str>,
    created_at: i64,
) -> MemoryInsert {
    MemoryInsert {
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
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
        source_prompt_created_at: None,
    }
}

async fn seed(db: &dyn Db, row: MemoryInsert) {
    vector::insert_vector(db, &row).await.expect("insert");
}

async fn set_pinned(db: &dyn Db, id: &str) {
    db.execute(
        "UPDATE memories SET is_pinned = 1 WHERE id = ?1",
        vec![Value::Text(id.to_string())],
    )
    .await
    .expect("pin");
}

async fn set_type_raw(db: &dyn Db, id: &str, memory_type: Option<&str>) {
    let value = match memory_type {
        Some(t) => Value::Text(t.to_string()),
        None => Value::Null,
    };
    db.execute(
        "UPDATE memories SET type = ?1 WHERE id = ?2",
        vec![value, Value::Text(id.to_string())],
    )
    .await
    .expect("set type");
}

#[tokio::test]
async fn test_graph_projection_other_bucket_collapses_null_empty_and_unknown_types() {
    let (_dir, db) = setup_db("graph-other-bucket").await;
    for (id, ty) in [
        ("m1", Some("fact")),
        ("m2", Some("decision")),
        ("m3", None),
        ("m4", Some("")),
        ("m5", Some("workflow")),
        ("m6", Some("Fact")),
        ("m7", Some("preference")),
    ] {
        seed(db.as_ref(), insert(id, id, TAG, Some("note"), 1000)).await;
        set_type_raw(db.as_ref(), id, ty).await;
    }

    let got = graph_bucket_projection(db.as_ref(), TAG)
        .await
        .expect("projection");
    assert_eq!(got.totals[0], 1, "facts total");
    assert_eq!(got.totals[1], 1, "decisions total");
    assert_eq!(
        got.totals[2], 5,
        "other total: NULL, empty, workflow, Fact, preference"
    );
    assert_eq!(got.leaves[0].len(), 1);
    assert_eq!(got.leaves[1].len(), 1);
    assert_eq!(got.leaves[2].len(), 5);
}

#[tokio::test]
async fn test_graph_projection_orders_by_created_desc_then_id_asc() {
    let (_dir, db) = setup_db("graph-order").await;
    // equal created_at: id ASC must win (a1 before b2)
    seed(db.as_ref(), insert("b2", "b", TAG, Some("fact"), 2000)).await;
    seed(db.as_ref(), insert("a1", "a", TAG, Some("fact"), 2000)).await;
    seed(db.as_ref(), insert("c3", "c", TAG, Some("fact"), 1000)).await;

    let got = graph_bucket_projection(db.as_ref(), TAG)
        .await
        .expect("projection");
    let ids: Vec<&str> = got.leaves[0].iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["a1", "b2", "c3"], "created_at DESC, id ASC");
}

#[tokio::test]
async fn test_graph_projection_limits_each_bucket_to_ten_leaves_with_exact_total() {
    let (_dir, db) = setup_db("graph-limit").await;
    for i in 0..12i64 {
        let id = format!("f{i:02}");
        seed(db.as_ref(), insert(&id, &id, TAG, Some("fact"), 1000 + i)).await;
    }

    let got = graph_bucket_projection(db.as_ref(), TAG)
        .await
        .expect("projection");
    assert_eq!(got.totals[0], 12, "exact total");
    assert_eq!(got.leaves[0].len(), 10, "top 10 leaves");
    // newest first
    assert_eq!(got.leaves[0][0].id, "f11");
    assert_eq!(got.leaves[0][9].id, "f02");
}

#[tokio::test]
async fn test_graph_projection_pinned_older_row_does_not_outrank_newer() {
    let (_dir, db) = setup_db("graph-pinned").await;
    seed(
        db.as_ref(),
        insert("old-pinned", "old", TAG, Some("fact"), 1000),
    )
    .await;
    seed(
        db.as_ref(),
        insert("new-unpinned", "new", TAG, Some("fact"), 2000),
    )
    .await;
    set_pinned(db.as_ref(), "old-pinned").await;

    let got = graph_bucket_projection(db.as_ref(), TAG)
        .await
        .expect("projection");
    let ids: Vec<&str> = got.leaves[0].iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["new-unpinned", "old-pinned"],
        "pinned does not outrank newer"
    );
}

#[tokio::test]
async fn test_graph_projection_wrong_tag_and_unknown_tag_are_empty() {
    let (_dir, db) = setup_db("graph-tag-filter").await;
    // positive control: one fact under TAG
    seed(
        db.as_ref(),
        insert("p1", "project fact", TAG, Some("fact"), 1000),
    )
    .await;
    // sentinel under another project tag
    seed(
        db.as_ref(),
        insert("s1", "sentinel", OTHER_TAG, Some("fact"), 1000),
    )
    .await;

    let got = graph_bucket_projection(db.as_ref(), TAG)
        .await
        .expect("projection");
    assert_eq!(got.totals[0], 1, "positive control: facts.total == 1");
    assert_eq!(got.leaves[0].len(), 1);
    assert_eq!(got.leaves[0][0].id, "p1");
    let all_ids: Vec<&str> = got
        .leaves
        .iter()
        .flat_map(|b| b.iter().map(|r| r.id.as_str()))
        .collect();
    assert!(!all_ids.contains(&"s1"), "sentinel must be absent");

    let unknown = graph_bucket_projection(db.as_ref(), "opencode_project_0000000000000000")
        .await
        .expect("projection");
    assert_eq!(unknown.totals, [0, 0, 0]);
    assert!(unknown.leaves.iter().all(|b| b.is_empty()));
}

struct CountingDb {
    inner: DbHandle,
    query_count: AtomicUsize,
}

impl CountingDb {
    fn new(inner: DbHandle) -> Self {
        Self {
            inner,
            query_count: AtomicUsize::new(0),
        }
    }
    fn queries(&self) -> usize {
        self.query_count.load(Ordering::SeqCst)
    }
}

impl Db for CountingDb {
    fn execute(
        &self,
        sql: &str,
        params: Vec<Value>,
    ) -> BoxFuture<'_, Result<ExecResult, StoreError>> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: Vec<Value>) -> BoxFuture<'_, Result<Vec<Row>, StoreError>> {
        self.query_count.fetch_add(1, Ordering::SeqCst);
        self.inner.query(sql, params)
    }
    fn batch(
        &self,
        statements: Vec<Statement>,
        mode: BatchMode,
    ) -> BoxFuture<'_, Result<Vec<ExecResult>, StoreError>> {
        self.inner.batch(statements, mode)
    }
}

#[tokio::test]
async fn test_graph_projection_issues_one_statement_per_call() {
    let (_dir, db) = setup_db("graph-one-stmt").await;
    for i in 0..12i64 {
        seed(
            db.as_ref(),
            insert(&format!("f{i}"), "f", TAG, Some("fact"), 100 + i),
        )
        .await;
    }
    for i in 0..3i64 {
        seed(
            db.as_ref(),
            insert(&format!("d{i}"), "d", TAG, Some("decision"), 200 + i),
        )
        .await;
    }
    for i in 0..5i64 {
        seed(
            db.as_ref(),
            insert(&format!("o{i}"), "o", TAG, Some("workflow"), 300 + i),
        )
        .await;
    }

    let counting = CountingDb::new(db);
    let got = graph_bucket_projection(&counting, TAG)
        .await
        .expect("projection");
    assert_eq!(
        counting.queries(),
        1,
        "exactly one query call per projection"
    );
    // fixture-correctness check (also passes for two-statement impl, but not
    // cited as the discriminator - assertion (a) above is the discriminator).
    assert_eq!(got.totals, [12, 3, 5]);
    assert_eq!(got.leaves[0].len(), 10);
    assert_eq!(got.leaves[1].len(), 3);
    assert_eq!(got.leaves[2].len(), 5);
}

#[tokio::test]
async fn test_graph_projection_label_is_160_chars_multibyte() {
    let (_dir, db) = setup_db("graph-label").await;
    let content: String = "é".repeat(200);
    seed(db.as_ref(), insert("m1", &content, TAG, Some("fact"), 1000)).await;

    let got = graph_bucket_projection(db.as_ref(), TAG)
        .await
        .expect("projection");
    assert_eq!(got.totals[0], 1);
    assert_eq!(got.leaves[0].len(), 1);
    let label = &got.leaves[0][0].label;
    assert_eq!(label.chars().count(), 160, "label truncated to 160 chars");
    assert!(label.is_char_boundary(label.len()), "valid UTF-8 boundary");
}

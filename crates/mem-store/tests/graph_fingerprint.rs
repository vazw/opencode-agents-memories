//! Step 2 RED / GREEN: real-file Turso tests for the graph store fingerprint
//! (`COUNT(*)`, `COALESCE(MAX(updated_at), 0)`, `COALESCE(SUM(is_pinned), 0)`).

mod common;

use mem_store::db::DbHandle;
use mem_store::sql;
use mem_store::vector::{self, MemoryInsert};

async fn setup_db(label: &str) -> DbHandle {
    let config = common::test_store_config(label, 4, 1000);
    let db = common::open_real_db(&config, "shard.db")
        .await
        .expect("open test database");
    db.execute(&sql::memories_ddl(4), vec![])
        .await
        .expect("memories ddl");
    for statement in [
        sql::MEMORY_SHARD_V2_ALTER,
        sql::MEMORY_SHARD_V2_INDEX,
        sql::MEMORY_SHARD_V2_BACKFILL,
        mem_store::shard_retention_sql::RETENTION_STAMP_ALTER,
    ] {
        db.execute(statement, vec![]).await.expect("memories v2");
    }
    db
}

fn row(id: &str, created_at: i64, updated_at: i64) -> MemoryInsert {
    MemoryInsert {
        id: id.to_string(),
        content: format!("content of {id}"),
        vector: vec![1.0, 0.0, 0.0, 0.0],
        tags_vector: None,
        container_tag: "opencode_project_0000000000000000".to_string(),
        tags: None,
        memory_type: Some("fact".to_string()),
        created_at,
        updated_at,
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

#[tokio::test]
async fn test_graph_fingerprint_counts_rows_and_max_updated_at() {
    let db = setup_db("graph-fingerprint-rows").await;
    // created_at deliberately ordered differently from updated_at: a
    // `MAX(created_at)` mutant answers 700 instead of 2000.
    vector::insert_vector(db.as_ref(), &row("a", 500, 1000))
        .await
        .expect("insert a");
    vector::insert_vector(db.as_ref(), &row("b", 600, 2000))
        .await
        .expect("insert b");
    vector::insert_vector(db.as_ref(), &row("c", 700, 500))
        .await
        .expect("insert c");

    let got = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint");
    assert_eq!(got, (3, 2000, 0));
}

#[tokio::test]
async fn test_graph_fingerprint_empty_shard_is_zero_not_null() {
    let db = setup_db("graph-fingerprint-empty").await;
    let got = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint");
    assert_eq!(got, (0, 0, 0));
}

/// A pin cannot move `updated_at` (`PIN_MEMORY` only writes `is_pinned`), so the
/// fingerprint must carry the pinned-row sum or a warm graph cache serves the
/// pre-pin body forever.
#[tokio::test]
async fn test_pin_moves_the_fingerprint() {
    let db = setup_db("graph-fingerprint-pin").await;
    vector::insert_vector(db.as_ref(), &row("a", 500, 1000))
        .await
        .expect("insert a");

    let before = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint before");
    vector::pin_memory(db.as_ref(), "a").await.expect("pin a");
    let after = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint after");

    assert_ne!(before, after, "a pin must move the fingerprint");
    assert_eq!(after.2, 1, "the pinned sum counts the pinned row");
    assert_eq!(
        (after.0, after.1),
        (before.0, before.1),
        "only the sum moves"
    );
}

/// The named mutant is `COUNT(is_pinned)` where `SUM(is_pinned)` belongs: it
/// reads the row count (2) instead of the pinned count (1), and 2 again where
/// the correct read is 0. `is_pinned` is never NULL, so `COUNT` always counts
/// every row.
#[tokio::test]
async fn test_pin_then_unpin_restores_the_pinned_sum() {
    let db = setup_db("graph-fingerprint-pin-round-trip").await;
    vector::insert_vector(db.as_ref(), &row("a", 500, 1000))
        .await
        .expect("insert a");
    vector::insert_vector(db.as_ref(), &row("b", 600, 2000))
        .await
        .expect("insert b");

    let before = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint before");
    vector::pin_memory(db.as_ref(), "a").await.expect("pin a");
    let after = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint after pin");
    assert_eq!(after.2, 1, "one pinned row");

    vector::unpin_memory(db.as_ref(), "a")
        .await
        .expect("unpin a");
    let restored = vector::graph_fingerprint(db.as_ref())
        .await
        .expect("fingerprint after unpin");
    assert_eq!(
        (restored.2, restored.1, restored.0),
        (0, before.1, before.0),
        "unpin restores the sum; count and max stay put"
    );
}

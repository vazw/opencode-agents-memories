//! Issue 188 — the store-side session erase seam
//! [`ShardManager::delete_memories_by_session`].
//!
//! One scope owns many shard files, so a session's rows can live in the active
//! shard AND in retired ones, and a consolidation-derived row can carry the id
//! in metadata only (`session_id` NULL). The seam migrates each shard on touch
//! (`ensure_shard_schema`; a v1 shard has no `session_id` column), deletes the
//! exact predicate, adopts each touched shard's own committed count and
//! re-counts the same predicate.
//!
//! The fixtures use the real turso connections over a temp root
//! (`common::real_components`); `max_vectors_per_shard = 1` forces one row per
//! shard, so every shard is visited and the raw NULL-session row lands in the
//! ACTIVE shard (the mutant that filters to `is_active` erases only it).

mod common;

use mem_store::db::{BatchMode, Value, query_one};
use mem_store::schema_migrations::{
    MigrationOptions, apply_schema_migrations, memory_shard_migrations,
};
use mem_store::scope::Scope;
use mem_store::shard_facts::sync_count_statement;
use mem_store::shard_manager::ShardManager;
use mem_store::vector::{MemoryInsert, insert_vector_statement};

/// The project hash `common::FixedScopeResolver`-style fixtures use; 16
/// lowercase hex, as `assert_safe_scope_hash` requires.
const HASH: &str = "0123456789abcdef";
/// The container tag every fixture row carries.
const TAG: &str = "opencode_project_0123456789abcdef";

fn vector() -> Vec<f32> {
    vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
}

/// Inserts one row through the production statement builder, then syncs the
/// shard's committed count and adopts it into the registry.
async fn insert_session_row(
    manager: &ShardManager,
    id: &str,
    session: Option<&str>,
    metadata: Option<String>,
) {
    let info = manager
        .get_write_shard(Scope::Project, HASH)
        .await
        .expect("resolve the write shard");
    let db = manager.open_shard(&info.db_path).await.expect("open shard");
    let insert = MemoryInsert {
        id: id.to_string(),
        content: format!("row {id}"),
        vector: vector(),
        tags_vector: None,
        container_tag: TAG.to_string(),
        tags: None,
        memory_type: None,
        created_at: 1,
        updated_at: 1,
        metadata,
        session_id: session.map(str::to_string),
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
        source_prompt_created_at: None,
    };
    let statement = insert_vector_statement(&insert).expect("statement builds");
    db.batch(vec![statement, sync_count_statement()], BatchMode::Write)
        .await
        .expect("insert the row");
    manager
        .adopt_stored_count(db.as_ref(), info.id)
        .await
        .expect("adopt the committed count");
}

/// Inserts a row via direct SQL with `session_id` explicitly NULL — the only
/// shape that reaches the metadata `OR` arm (`insert_vector_statement`
/// backfills the column from the metadata `sessionID`).
async fn insert_raw_null_session(manager: &ShardManager, id: &str, metadata: String) {
    let info = manager
        .get_write_shard(Scope::Project, HASH)
        .await
        .expect("resolve the write shard");
    let db = manager.open_shard(&info.db_path).await.expect("open shard");
    let vector_json = mem_store::serde_json::to_string(&vector()).expect("vector json");
    db.execute(
        "INSERT INTO memories (id, content, vector, container_tag, created_at, updated_at, metadata, session_id) \
         VALUES (?, ?, vector32(?), ?, ?, ?, ?, NULL)",
        vec![
            Value::Text(id.to_string()),
            Value::Text(format!("row {id}")),
            Value::Text(vector_json),
            Value::Text(TAG.to_string()),
            Value::Integer(1),
            Value::Integer(1),
            Value::Text(metadata),
        ],
    )
    .await
    .expect("insert the raw NULL-session row");
    db.batch(vec![sync_count_statement()], BatchMode::Write)
        .await
        .expect("sync the committed count");
    manager
        .adopt_stored_count(db.as_ref(), info.id)
        .await
        .expect("adopt the committed count");

    let row = query_one(
        db.as_ref(),
        "SELECT session_id FROM memories WHERE id = ?",
        vec![Value::Text(id.to_string())],
    )
    .await
    .expect("select the new row")
    .expect("the row exists");
    assert!(row.get("session_id").is_some(), "the column exists");
    assert_eq!(
        row.text("session_id"),
        None,
        "the raw row's session_id is NULL"
    );
}

/// `true` when `id` is readable in any shard of the scope.
async fn exists(manager: &ShardManager, id: &str) -> bool {
    manager
        .find_memory_in_scope(Scope::Project, HASH, id)
        .await
        .expect("scope-wide lookup")
        .is_some()
}

/// The erasure covers the column arm in retired AND active shards, and the
/// exact metadata arm for a raw NULL-session row; anything not linked to the
/// session survives.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn delete_memories_by_session_erases_every_shard_and_both_arms() {
    let config = common::test_store_config("m188-erase", 8, 1);
    let (_config, _connections, manager) = common::real_components(config).await;

    insert_session_row(&manager, "r1", Some("sess-p"), None).await;
    insert_session_row(&manager, "r2", Some("sess-p"), None).await;
    insert_session_row(&manager, "r3", Some("sess-q"), None).await;
    insert_session_row(
        &manager,
        "r5",
        None,
        Some(
            r#"{"markdownRelPath":"notes/sess-p.md","markdownContentHash":"c","source":"markdown"}"#
                .to_string(),
        ),
    )
    .await;
    insert_raw_null_session(
        &manager,
        "r4",
        r#"{"source":"auto-capture","sessionID":"sess-p"}"#.to_string(),
    )
    .await;

    // Non-vacuous: every fixture row really exists before the erase.
    for id in ["r1", "r2", "r3", "r4", "r5"] {
        assert!(exists(&manager, id).await, "the fixture seeds {id}");
    }

    let counts = manager
        .delete_memories_by_session(Scope::Project, HASH, "sess-p")
        .await
        .expect("a healthy scope erases");

    assert_eq!(counts.erased, 3, "r1, r2 (column arm) and r4 (OR arm)");
    assert_eq!(counts.remaining, 0, "the predicate re-count is zero");

    assert!(
        !exists(&manager, "r1").await,
        "the retired column row is gone"
    );
    assert!(
        !exists(&manager, "r2").await,
        "the other column row is gone"
    );
    assert!(
        !exists(&manager, "r4").await,
        "the raw NULL-session row is gone through the OR arm"
    );
    assert!(
        exists(&manager, "r3").await,
        "another session's row survives"
    );
    assert!(
        exists(&manager, "r5").await,
        "the folder row whose path contains the id survives"
    );
}

/// A v1 shard has no `session_id` column: the seam must migrate on touch
/// before the predicate, and the migrated row then matches.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn delete_memories_by_session_migrates_a_v1_shard_first() {
    let config = common::test_store_config("m188-erase-v1", 8, 1);
    // A shard lives under `<root>/projects/` (`stored_path_string` writes
    // `<scope>s/<basename>`), so the fixture file must sit there too.
    std::fs::create_dir_all(config.storage_path.join("projects")).expect("create the scope dir");
    let path = config.storage_path.join("projects").join("shard-v1.db");
    let db = common::open_real_db(&config, "projects/shard-v1.db")
        .await
        .expect("open the raw shard");

    // ONLY the v1 slice: the full set would stamp v4 regardless of max_known.
    let migrations = memory_shard_migrations(8);
    apply_schema_migrations(
        db.as_ref(),
        &migrations[..1],
        &MigrationOptions {
            db_path: None,
            label: "memory-shard",
            max_known: 4,
        },
        None,
    )
    .await
    .expect("apply only the v1 migration");

    let version = query_one(db.as_ref(), "PRAGMA user_version", Vec::new())
        .await
        .expect("user_version")
        .and_then(|row| row.i64("user_version"))
        .expect("a user_version row");
    assert_eq!(version, 1, "the shard is stamped v1");
    let columns = db
        .query("PRAGMA table_info(memories)", Vec::new())
        .await
        .expect("table_info");
    let names: Vec<String> = columns.iter().filter_map(|row| row.text("name")).collect();
    assert!(
        !names.iter().any(|name| name == "session_id"),
        "a v1 shard has no session_id column: {names:?}"
    );

    let vector_json = mem_store::serde_json::to_string(&vector()).expect("vector json");
    db.execute(
        "INSERT INTO memories (id, content, vector, container_tag, created_at, updated_at, metadata) \
         VALUES (?, ?, vector32(?), ?, ?, ?, ?)",
        vec![
            Value::Text("v1-row".to_string()),
            Value::Text("v1 content".to_string()),
            Value::Text(vector_json),
            Value::Text(TAG.to_string()),
            Value::Integer(1),
            Value::Integer(1),
            Value::Text(r#"{"source":"auto-capture","sessionID":"sess-v1"}"#.to_string()),
        ],
    )
    .await
    .expect("insert the v1 row by direct SQL");
    drop(db);

    let (_config, _connections, manager) = common::real_components(config).await;
    manager
        .register_existing_shard(Scope::Project, HASH, 1, &path, 1, true)
        .await
        .expect("register the v1 shard");

    let counts = manager
        .delete_memories_by_session(Scope::Project, HASH, "sess-v1")
        .await
        .expect("migrate-on-touch then erase");

    assert_eq!(counts.erased, 1, "the migrated metadata row is erased");
    assert_eq!(counts.remaining, 0, "the predicate re-count is zero");
    assert!(!exists(&manager, "v1-row").await, "the v1 row is gone");
}

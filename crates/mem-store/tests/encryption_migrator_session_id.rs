//! Issue 188 (iii) / issue 189: `dump_and_reload_encrypted` must preserve the
//! source shard's `session_id` and `source_prompt_created_at` columns and copy
//! its `PRAGMA user_version`.
//!
//! The migrator copies the source table DDL verbatim, so a staged file's schema
//! is the source schema; what it must also carry is the source's row values for
//! those two optional columns and the version stamp that says the schema is
//! already migrated. With the stamp copied, a current-build shard lands staged
//! at v4 and the ready-gate `ensure_shard_schema` has nothing to re-run; with
//! both columns bound, the values survive.
//!
//! The fixture's column value (`sess-column`) deliberately differs from
//! `metadata.sessionID` (`sess-meta`): the column is authoritative for a v2+
//! shard (`shard_consolidation.rs` copies it verbatim), so an implementation
//! that re-derived it from metadata would be observable here.

mod common;

use std::path::Path;

use mem_store::config::StoreConfig;
use mem_store::db::{ConnectFactory, ConnectOptions, Db, EncryptionOptions, Row, Value};
use mem_store::encryption_migrator::dump_and_reload_encrypted;
use mem_store::platform::Platform;

const DIMS: u32 = 768;
/// The source `memories.session_id` value: the copy must carry this.
const COLUMN_SESSION: &str = "sess-column";
/// The source `metadata.sessionID` value: deliberately different, so a
/// metadata re-derivation is caught.
const META_SESSION: &str = "sess-meta";

/// The upstream 16-column INSERT list the migrator uses (no `session_id`).
const UPSTREAM_INSERT: &str = "INSERT INTO memories \
    (id, content, vector, container_tag, tags, type, created_at, updated_at, metadata, \
     display_name, user_name, user_email, project_path, project_name, git_repo_url, is_pinned) \
    VALUES (?,?,vector32(?),?,?,?,?,?,?,?,?,?,?,?,?,?)";

fn encrypted_options(config: &StoreConfig, key: &str) -> ConnectOptions {
    let mut options = ConnectOptions::for_config(config, Platform::current());
    options.encryption = Some(EncryptionOptions {
        cipher: "aes256gcm".to_string(),
        hexkey: key.to_string(),
    });
    options
}

fn vector_json(seed: f32) -> String {
    mem_store::serde_json::to_string(&vec![seed; DIMS as usize]).expect("json")
}

/// A current-build plaintext shard: the stored DDL carries `session_id` (v2) and
/// `source_prompt_created_at` (v4), two rows differ in whether they carry a tags
/// vector, and the shard is stamped v4.
async fn build_current_ddl_plaintext(config: &StoreConfig, path: &Path) {
    let db = mem_store::db::turso_connect_factory()
        .connect(
            path.to_path_buf(),
            ConnectOptions::for_config(config, Platform::current()),
        )
        .await
        .expect("plain open");
    db.execute(mem_store::sql::shard_metadata_ddl(), Vec::new())
        .await
        .expect("shard_metadata ddl");
    db.execute(&mem_store::sql::memories_ddl(DIMS), Vec::new())
        .await
        .expect("memories ddl");
    db.execute(mem_store::sql::MEMORY_SHARD_V2_ALTER, Vec::new())
        .await
        .expect("v2 alter");
    db.execute(
        mem_store::shard_retention_sql::RETENTION_STAMP_ALTER,
        Vec::new(),
    )
    .await
    .expect("v4 alter");
    db.execute(
        UPSTREAM_INSERT,
        vec![
            Value::Text("enc-row".to_string()),
            Value::Text("content".to_string()),
            Value::Text(vector_json(1.0)),
            Value::Text("opencode_project_0123456789abcdef".to_string()),
            Value::Null,
            Value::Null,
            Value::Integer(1),
            Value::Integer(1),
            Value::Text(format!(
                r#"{{"source":"auto-capture","sessionID":"{META_SESSION}"}}"#
            )),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Integer(0),
        ],
    )
    .await
    .expect("upstream column list insert");
    // The values to preserve. `session_id` exists, so this is a legal write.
    db.execute(
        "UPDATE memories SET session_id = ? WHERE id = 'enc-row'",
        vec![Value::Text(COLUMN_SESSION.to_string())],
    )
    .await
    .expect("stamp session_id on the source row");
    db.execute(
        "UPDATE memories SET source_prompt_created_at = 1234567890 WHERE id = 'enc-row'",
        Vec::new(),
    )
    .await
    .expect("stamp the retention column on the source row");
    // The tags branch: a second row whose `tags_vector` is non-NULL, so the
    // migrator takes the tags INSERT and must keep the tags slot at index 3.
    db.execute(
        mem_store::sql::INSERT_WITH_TAGS,
        vec![
            Value::Text("enc-tags".to_string()),
            Value::Text("tags content".to_string()),
            Value::Text(vector_json(0.5)),
            Value::Text(vector_json(0.25)),
            Value::Text("opencode_project_0123456789abcdef".to_string()),
            Value::Null,
            Value::Null,
            Value::Integer(2),
            Value::Integer(2),
            Value::Text(format!(
                r#"{{"source":"auto-capture","sessionID":"{META_SESSION}"}}"#
            )),
            Value::Text(COLUMN_SESSION.to_string()),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ],
    )
    .await
    .expect("tags row insert");
    // Stamp the source the way a real current-build shard is stamped; the dump
    // copies it, so the staged file must come back 4.
    db.execute("PRAGMA user_version = 4", Vec::new())
        .await
        .expect("stamp the source shard v4");
    drop(db);
}

/// An upstream plaintext shard: v1 DDL only (no `session_id`, no retention
/// column), stamped v1, with the session in metadata. The v2 migration must be
/// free to backfill `session_id` from metadata after the dump.
async fn build_upstream_ddl_plaintext(config: &StoreConfig, path: &Path) {
    let db = mem_store::db::turso_connect_factory()
        .connect(
            path.to_path_buf(),
            ConnectOptions::for_config(config, Platform::current()),
        )
        .await
        .expect("plain open");
    db.execute(&mem_store::sql::memories_ddl(DIMS), Vec::new())
        .await
        .expect("memories ddl");
    db.execute(
        UPSTREAM_INSERT,
        vec![
            Value::Text("enc-row".to_string()),
            Value::Text("content".to_string()),
            Value::Text(vector_json(1.0)),
            Value::Text("opencode_project_0123456789abcdef".to_string()),
            Value::Null,
            Value::Null,
            Value::Integer(1),
            Value::Integer(1),
            Value::Text(format!(r#"{{"sessionID":"{META_SESSION}"}}"#)),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Integer(0),
        ],
    )
    .await
    .expect("upstream column list insert");
    db.execute("PRAGMA user_version = 1", Vec::new())
        .await
        .expect("stamp the source shard v1");
    drop(db);
}

async fn row_of(db: &dyn Db, id: &str) -> Option<Row> {
    mem_store::db::query_one(
        db,
        "SELECT * FROM memories WHERE id = ?",
        vec![Value::Text(id.to_string())],
    )
    .await
    .expect("row read")
}

async fn column_of(db: &dyn Db, id: &str, column: &str) -> Option<String> {
    row_of(db, id).await.and_then(|row| row.text(column))
}

async fn stamp_of(db: &dyn Db, id: &str) -> Option<i64> {
    row_of(db, id)
        .await
        .and_then(|row| row.i64("source_prompt_created_at"))
}

async fn staged_user_version(db: &dyn Db) -> i64 {
    mem_store::db::query_one(db, "PRAGMA user_version", Vec::new())
        .await
        .expect("staged user_version")
        .and_then(|row| row.i64("user_version"))
        .unwrap_or(-1)
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn encryption_migration_preserves_session_id() {
    let key = common::hex_key_64();
    let config = common::encrypted_store_config("m188-enc-session", &key);
    let (config, connections, manager) = common::real_components(config.clone()).await;
    let _proof = common::exclusive_root(&config.storage_path);
    let storage = config.storage_path.clone();
    let db_path = storage.join("shard.db");
    build_current_ddl_plaintext(&config, &db_path).await;

    dump_and_reload_encrypted(&storage, &db_path, &connections, &config)
        .await
        .expect("dump_and_reload_encrypted");

    let db = mem_store::db::turso_connect_factory()
        .connect(db_path.clone(), encrypted_options(&config, &key))
        .await
        .expect("encrypted open");
    let before = column_of(db.as_ref(), "enc-row", "session_id").await;
    let staged_version = staged_user_version(db.as_ref()).await;
    assert_eq!(
        staged_version, 4,
        "the dump copies the source's version stamp"
    );
    let version = match manager.ensure_shard_schema(db.as_ref(), DIMS).await {
        Ok(version) => version,
        Err(error) => panic!(
            "a current-build shard must still migrate after encryption: {error}; \
             staged session_id before migration = {before:?}"
        ),
    };
    let after = column_of(db.as_ref(), "enc-row", "session_id").await;
    println!("encryption_migration: before={before:?} after={after:?} user_version={version}");
    assert_eq!(version, 4, "the encrypted shard stays at v4");
    assert_eq!(
        after.as_deref(),
        Some(COLUMN_SESSION),
        "the encryption copy must preserve the session_id column, not re-derive it from metadata"
    );
    assert_eq!(
        column_of(db.as_ref(), "enc-tags", "session_id")
            .await
            .as_deref(),
        Some(COLUMN_SESSION),
        "the tags branch must preserve session_id too"
    );
    assert_eq!(
        stamp_of(db.as_ref(), "enc-row").await,
        Some(1234567890),
        "the encryption copy must preserve the retention stamp"
    );
    drop(db);
    let _ = common::cleanup_temp_dir(&storage);
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn encryption_migration_backfills_session_id_for_upstream_ddl() {
    let key = common::hex_key_64();
    let config = common::encrypted_store_config("m188-enc-upstream", &key);
    let (config, connections, manager) = common::real_components(config.clone()).await;
    let _proof = common::exclusive_root(&config.storage_path);
    let storage = config.storage_path.clone();
    let db_path = storage.join("shard.db");
    build_upstream_ddl_plaintext(&config, &db_path).await;

    dump_and_reload_encrypted(&storage, &db_path, &connections, &config)
        .await
        .expect("dump_and_reload_encrypted");

    let db = mem_store::db::turso_connect_factory()
        .connect(db_path.clone(), encrypted_options(&config, &key))
        .await
        .expect("encrypted open");
    assert_eq!(
        staged_user_version(db.as_ref()).await,
        1,
        "the dump copies an upstream source's version stamp"
    );
    let version = manager
        .ensure_shard_schema(db.as_ref(), DIMS)
        .await
        .expect("an upstream shard must migrate after encryption");
    assert_eq!(version, 4, "the encrypted shard reaches v4");
    assert_eq!(
        column_of(db.as_ref(), "enc-row", "session_id")
            .await
            .as_deref(),
        Some(META_SESSION),
        "with no source column the v2 backfill supplies metadata's sessionID"
    );
    drop(db);
    let _ = common::cleanup_temp_dir(&storage);
}

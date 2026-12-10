//! Issue 188 (iii), filed defect: `dump_and_reload_encrypted` must preserve
//! `session_id` when the source shard's stored DDL already carries the column.
//!
//! `crates/mem-store/src/encryption_migrator.rs` copies the source table DDL
//! verbatim (`copy_source_into_staged`, `:271-299`) but writes rows through the
//! 16-column upstream INSERT list (`:151-165`), which has no `session_id`, and
//! it never copies `PRAGMA user_version`. The source is stamped v4; the dump
//! copies the DDL but not `user_version`, so the staged file is 0. The staged
//! column is therefore all-NULL and the erase leg's required
//! `ensure_shard_schema` fails `duplicate column name: session_id`, so no
//! predicate can run on that shard at all.
//!
//! This test is **RED on HEAD until issue 189** fixes the migrator (bind
//! `session_id` from the source column, or tolerate an already-present column
//! at `user_version` 0). It encodes the desired contract, not the observed
//! defect: the defect is recorded in
//! `docs/evidence/capture-summary-erase-20261210/MEASUREMENT.md` (iii) and owned
//! by `.scratch/rust-port/issues/189-encryption-migrator-drops-session-id.md`.

mod common;

use std::path::Path;

use mem_store::config::StoreConfig;
use mem_store::db::{ConnectFactory, ConnectOptions, Db, EncryptionOptions, Value};
use mem_store::encryption_migrator::dump_and_reload_encrypted;
use mem_store::platform::Platform;

const DIMS: u32 = 768;
const SESSION: &str = "sess-188";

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

/// A current-build plaintext shard: stored DDL carries `session_id` (the ALTER
/// rewrote the table), and the row carries a value that must survive.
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
        UPSTREAM_INSERT,
        vec![
            Value::Text("enc-row".to_string()),
            Value::Text("content".to_string()),
            Value::Text(
                mem_store::serde_json::to_string(&vec![1.0_f32; DIMS as usize]).expect("json"),
            ),
            Value::Text("opencode_project_0123456789abcdef".to_string()),
            Value::Null,
            Value::Null,
            Value::Integer(1),
            Value::Integer(1),
            Value::Text(format!(
                r#"{{"source":"auto-capture","sessionID":"{SESSION}"}}"#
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
    // The value to preserve. `session_id` exists, so this is a legal write.
    db.execute(
        "UPDATE memories SET session_id = ? WHERE id = 'enc-row'",
        vec![Value::Text(SESSION.to_string())],
    )
    .await
    .expect("stamp session_id on the source row");
    // Stamp the source the way a real current-build shard is stamped. The
    // dump copies the table DDL but never `PRAGMA user_version`
    // (`encryption_migrator.rs:271-305`), so the staged file must come back 0.
    db.execute("PRAGMA user_version = 4", Vec::new())
        .await
        .expect("stamp the source shard v4");
    drop(db);
}

async fn session_of(db: &dyn Db) -> Option<String> {
    mem_store::db::query_one(
        db,
        "SELECT * FROM memories WHERE id = 'enc-row'",
        Vec::new(),
    )
    .await
    .expect("row read")
    .and_then(|row| row.text("session_id"))
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
#[ignore = "RED by design until issue 189 fixes the encryption migrator; evidence: docs/evidence/capture-summary-erase-20261210/MEASUREMENT.md (iii)"]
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
    let before = session_of(db.as_ref()).await;
    let staged_version = mem_store::db::query_one(db.as_ref(), "PRAGMA user_version", Vec::new())
        .await
        .expect("staged user_version")
        .and_then(|row| row.i64("user_version"))
        .unwrap_or(-1);
    assert_eq!(
        staged_version, 0,
        "the dump does not copy the version stamp"
    );
    let version = match manager.ensure_shard_schema(db.as_ref(), DIMS).await {
        Ok(version) => version,
        Err(error) => panic!(
            "a current-build shard must still migrate after encryption: {error}; \
             staged session_id before migration = {before:?}"
        ),
    };
    let after = session_of(db.as_ref()).await;
    println!("encryption_migration: before={before:?} after={after:?} user_version={version}");
    assert_eq!(version, 4, "the encrypted shard reaches v4");
    assert_eq!(
        after.as_deref(),
        Some(SESSION),
        "the encryption copy must preserve session_id"
    );
    drop(db);
    let _ = common::cleanup_temp_dir(&storage);
}

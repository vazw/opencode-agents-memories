//! Issue 188 (ii)–(iv) + AC 3 — lock ordering, pre-v2 rows, one session / two
//! agents, and folder-owned rows.
//!
//! Tracked probe source: `docs/evidence/capture-summary-erase-20261210/measure188_erase.rs`.
//! Copied into `crates/mem-bridge/tests/` to compile against `tests/common/mod.rs`.
//! Blueprint: `20261210-1904-measure-188-erase-r5`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use common::{FakeEmbedder, OwnedAndForeignProbe, TestDir, unit_vector};
use mem_bridge::capture::{
    CaptureSummaryInput, CaptureWriterDeps, Tier1WriteOutcome, write_capture_summary,
};
use mem_bridge::project_scope::resolve_project_scope;
use mem_core::scope::Scope;
use mem_store::config::StoreConfig;
use mem_store::db::{
    ConnectFactory, ConnectOptions, DbHandle, Value, query_one, turso_connect_factory,
};
use mem_store::platform::{Platform, SystemProcessProbe};
use mem_store::vector::{MemoryInsert, get_memories_by_session_id};

const HASH: &str = "0123456789abcdef";
const TAG: &str = "opencode_project_0123456789abcdef";

fn raw_path(name: &str) -> PathBuf {
    Path::new(&std::env::var("RAW").expect("RAW must be exported (Step 0)")).join(name)
}

async fn open_raw(path: &Path, config: &StoreConfig) -> DbHandle {
    let options = ConnectOptions::for_config(config, Platform::current());
    turso_connect_factory()
        .connect(path.to_path_buf(), options)
        .await
        .expect("open raw shard")
}

fn git(args: &[&str], cwd: &Path) {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git on PATH");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn scratch_repo(name: &str) -> TestDir {
    let dir = TestDir::new(&format!("m188-{name}"));
    git(&["init", "-q", "-b", "main"], &dir);
    dir
}

fn input(capture_id: &str, session_id: &str) -> CaptureSummaryInput {
    CaptureSummaryInput {
        capture_id: capture_id.to_string(),
        session_id: session_id.to_string(),
        summary: "Fixed the login handler retry bug.\n\nTags: auth, bug-fix".to_string(),
        memory_type: "bug".to_string(),
        tags: vec!["auth".to_string(), "bug-fix".to_string()],
        prompt_id: Some("prompt-7".to_string()),
        source_prompt_created_at: None,
    }
}

// ---------------------------------------------------------------------------
// (ii) Lock ordering: the strict resolver refuses own-pid, the tolerant one
// resolves. The read (structural argument) is quoted in the record.
// ---------------------------------------------------------------------------
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn measure_188_lock_ordering() {
    let dir = TestDir::new("m188-lock");
    let manager =
        common::shard_manager_with_probe(dir.store_config(), Arc::new(SystemProcessProbe));

    let lock = mem_store::operation_lock::acquire_turso_operation_lock(
        dir.path(),
        Arc::new(SystemProcessProbe),
        "measure-188",
    )
    .expect("this process acquires its own operation lock");

    let strict = manager.get_write_shard(Scope::Project, HASH).await;
    let own_pid = match strict {
        Err(mem_store::error::StoreError::MigrationLocked { pid, .. }) => {
            assert_eq!(pid, std::process::id(), "the strict refusal names OUR pid");
            pid
        }
        other => panic!("strict get_write_shard must refuse on the live own lock, got {other:?}"),
    };

    let tolerant = manager
        .get_write_shard_allowing_own_lock(Scope::Project, HASH)
        .await;
    assert!(
        tolerant.is_ok(),
        "the own-tolerant resolver must succeed: {tolerant:?}"
    );

    lock.release();
    println!("strict=MigrationLocked{{pid={own_pid}}} tolerant=Ok");
}

// ---------------------------------------------------------------------------
// (iii) Pre-v2 rows: a v1 shard has no `session_id` column, the predicate
// refuses with the missing column, `ensure_shard_schema` backfills v2 and the
// row is then erased. The `OR` fallback is reachable and load-bearing.
// ---------------------------------------------------------------------------
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn measure_188_pre_v2_rows() {
    let dir = TestDir::new("m188-prev2");
    let mut config = dir.store_config();
    config.embedding_dimensions = 768;
    let path = dir.path().join("shard-v1.db");
    let db = open_raw(&path, &config).await;

    // ONLY the v1 slice: the full set would stamp v4 regardless of max_known.
    let migrations = mem_store::schema_migrations::memory_shard_migrations(768);
    mem_store::schema_migrations::apply_schema_migrations(
        db.as_ref(),
        &migrations[..1],
        &mem_store::schema_migrations::MigrationOptions {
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
        .expect("user_version row");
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

    // A v1 row carrying the metadata sessionID, as a pre-v2 writer left it.
    let vector_json = mem_store::serde_json::to_string(&vec![1.0_f32; 768]).expect("vector json");
    db.execute(
        "INSERT INTO memories (id, content, vector, container_tag, created_at, updated_at, metadata) \
         VALUES (?, ?, vector32(?), ?, ?, ?, ?)",
        vec![
            Value::Text("v1-row".to_string()),
            Value::Text("v1 content".to_string()),
            Value::Text(vector_json.clone()),
            Value::Text(TAG.to_string()),
            Value::Integer(1),
            Value::Integer(1),
            Value::Text(r#"{"source":"auto-capture","sessionID":"sess-188"}"#.to_string()),
        ],
    )
    .await
    .expect("insert the v1 row by direct SQL");

    // The predicate must fail on the ABSENT COLUMN, not merely "err".
    let err = get_memories_by_session_id(db.as_ref(), "sess-188")
        .await
        .expect_err("v1 shard must refuse the predicate: no session_id column");
    let display = format!("{err}");
    let (form, text) = if display.contains("no such column: session_id") {
        ("display", display.clone())
    } else {
        let debug = format!("{err:?}");
        assert!(
            debug.contains("no such column: session_id"),
            "expected the missing-column error, got display={display} debug={debug}"
        );
        ("debug", debug)
    };

    // Migrate-on-touch: the erase leg MUST call this before the predicate.
    let manager = common::shard_manager(config.clone());
    let migrated = manager
        .ensure_shard_schema(db.as_ref(), 768)
        .await
        .expect("ensure_shard_schema runs the full v1..v4 set");
    assert_eq!(migrated, 4, "the shard is now v4");

    let after_version = query_one(db.as_ref(), "PRAGMA user_version", Vec::new())
        .await
        .expect("user_version")
        .and_then(|row| row.i64("user_version"))
        .unwrap_or(-1);
    assert_eq!(after_version, 4);

    let backfilled = query_one(
        db.as_ref(),
        "SELECT session_id FROM memories WHERE id = 'v1-row'",
        Vec::new(),
    )
    .await
    .expect("row read")
    .and_then(|row| row.text("session_id"));
    assert_eq!(
        backfilled.as_deref(),
        Some("sess-188"),
        "the v2 backfill filled the pre-existing row's session_id"
    );

    let hits = get_memories_by_session_id(db.as_ref(), "sess-188")
        .await
        .expect("predicate after migration");
    assert_eq!(hits.len(), 1, "the migrated row matches via the column arm");

    // The fallback's only reachable case: a post-migration direct-SQL row with
    // `session_id` NULL and metadata `sessionID`. Dropping the OR arm would
    // leave it behind.
    db.execute(
        "INSERT INTO memories \
         (id, content, vector, container_tag, created_at, updated_at, metadata, session_id) \
         VALUES (?, ?, vector32(?), ?, ?, ?, ?, NULL)",
        vec![
            Value::Text("fallback-row".to_string()),
            Value::Text("fallback".to_string()),
            Value::Text(vector_json),
            Value::Text(TAG.to_string()),
            Value::Integer(2),
            Value::Integer(2),
            Value::Text(r#"{"source":"auto-capture","sessionID":"sess-188"}"#.to_string()),
        ],
    )
    .await
    .expect("insert the post-migration fallback row");

    let hits = get_memories_by_session_id(db.as_ref(), "sess-188")
        .await
        .expect("predicate with the fallback row");
    assert_eq!(
        hits.len(),
        2,
        "the OR arm matches the NULL-session metadata row"
    );
    assert!(
        hits.iter()
            .any(|row| row.text("id").as_deref() == Some("fallback-row")),
        "the fallback row is matched via the OR arm"
    );

    let report = format!(
        "v1 user_version=1\nv1 has_session_id_column=false\n\
         predicate_error_form={form}\npredicate_error={text}\n\
         after_migrate user_version=4\n\
         after_migrate v1_row.session_id=sess-188\n\
         predicate_after_migrate hits=1\n\
         fallback_row_matched=true hits_after_fallback=2\n"
    );
    fs::write(raw_path("prev2.txt"), report).expect("write prev2.txt");
}

// ---------------------------------------------------------------------------
// (iv) One session, two agents: two capture ids, one session, no agent field.
// ---------------------------------------------------------------------------
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn measure_188_two_agents() {
    let dir = TestDir::new("m188-two-agents");
    let shards = common::shard_manager_with_probe(
        dir.store_config(),
        Arc::new(OwnedAndForeignProbe {
            foreign_pid: 9_999_999,
        }),
    );
    let repo = scratch_repo("two-agents-repo");
    let env_name: BTreeMap<String, String> = [("PATH", std::env::var("PATH").unwrap_or_default())]
        .map(|(key, value)| (key.to_string(), value))
        .into_iter()
        .collect();
    let git_probe = mem_core::tags::probe::SystemGitProbe::new(&env_name);
    let resolver = mem_core::tags::TagResolver::new("opencode", None, None, &env_name, &git_probe);
    let scope = resolve_project_scope(&repo.to_string_lossy(), &resolver).expect("resolve scope");

    let deps = CaptureWriterDeps {
        shards: Arc::new(shards.clone()),
        embedder: Arc::new(FakeEmbedder::with_vector(unit_vector(0))),
        prompt_stamps: Arc::new(mem_bridge::capture::AbsentPromptStampSource),
    };

    for capture_id in [
        "019a0000-0000-7f00-8000-000000000101",
        "019a0000-0000-7f00-8000-000000000102",
    ] {
        let outcome = write_capture_summary(&deps, &scope, &input(capture_id, "sess-shared"))
            .await
            .expect("tier-1 write succeeds");
        assert_eq!(outcome, Tier1WriteOutcome::Written);
    }

    let shard = shards
        .get_write_shard_allowing_own_lock(Scope::Project, &scope.scope_hash)
        .await
        .expect("shard exists after the writes");
    let db = shards.open_shard(&shard.db_path).await.expect("open shard");

    let count = query_one(
        db.as_ref(),
        "SELECT COUNT(*) AS count FROM memories",
        Vec::new(),
    )
    .await
    .expect("count")
    .and_then(|row| row.i64("count"))
    .unwrap_or(-1);
    assert_eq!(count, 2, "two capture ids, two rows");

    let rows = db
        .query(
            "SELECT id, session_id, metadata FROM memories ORDER BY id",
            Vec::new(),
        )
        .await
        .expect("read both rows");
    let expected: BTreeSet<&str> = ["source", "sessionID", "captureTimestamp", "promptId"]
        .into_iter()
        .collect();
    let mut report = String::new();
    for row in &rows {
        assert_eq!(
            row.text("session_id").as_deref(),
            Some("sess-shared"),
            "both rows carry the shared session"
        );
        let metadata = row.text("metadata").unwrap_or_default();
        let value: mem_store::serde_json::Value =
            mem_store::serde_json::from_str(&metadata).expect("well-formed metadata");
        let object = value.as_object().expect("metadata is an object");
        let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            keys, expected,
            "exactly {{source, sessionID, captureTimestamp, promptId}}: {metadata}"
        );
        assert!(
            keys.iter().all(|key| !key.starts_with("agent")),
            "no agent discriminator: {metadata}"
        );
        report.push_str(&format!(
            "id={}\nsession_id={}\nmetadata={}\n",
            row.text("id").unwrap_or_default(),
            row.text("session_id").unwrap_or_default(),
            metadata
        ));
    }

    let hits = get_memories_by_session_id(db.as_ref(), "sess-shared")
        .await
        .expect("predicate");
    assert_eq!(hits.len(), 2, "the predicate returns both rows");

    fs::write(raw_path("two-agents.txt"), report).expect("write two-agents.txt");
}

// ---------------------------------------------------------------------------
// AC 3 — folder-owned rows survive because the natural shape carries no
// `sessionID`; the exact LIKE pattern does not match a path that contains the
// session id.
// ---------------------------------------------------------------------------
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn measure_188_folder_rows() {
    let dir = TestDir::new("m188-ac3");
    let shards = common::shard_manager(dir.store_config());
    let shard = common::create_shard(&shards, Scope::Project, HASH, 0).await;
    let db = shards.open_shard(&shard.db_path).await.expect("open shard");

    // 1. The natural folder row: `session_id` None, three build_row keys.
    let mut natural = MemoryInsert {
        id: "md-a".to_string(),
        content: "note a".to_string(),
        vector: unit_vector(0),
        tags_vector: None,
        container_tag: TAG.to_string(),
        tags: None,
        memory_type: None,
        created_at: 1,
        updated_at: 1,
        metadata: Some(
            r#"{"markdownRelPath":"notes/a.md","markdownContentHash":"aaa","source":"markdown"}"#
                .to_string(),
        ),
        session_id: None,
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
        source_prompt_created_at: None,
    };
    mem_store::vector::insert_vector(db.as_ref(), &natural)
        .await
        .expect("insert natural folder row");
    let stored = query_one(
        db.as_ref(),
        "SELECT session_id FROM memories WHERE id = 'md-a'",
        Vec::new(),
    )
    .await
    .expect("row read")
    .expect("row exists")
    .text("session_id");
    assert!(
        stored.is_none(),
        "the natural folder row has NULL session_id"
    );
    assert_eq!(
        get_memories_by_session_id(db.as_ref(), "sess-188")
            .await
            .expect("predicate")
            .len(),
        0,
        "the predicate does not touch the natural folder row"
    );

    // 2. The adversarial explicit-sessionID folder row: it IS matched, proving
    //    the natural shape (not an explicit exclusion) protects folder rows.
    natural.id = "md-b".to_string();
    natural.metadata = Some(
        r#"{"markdownRelPath":"notes/b.md","markdownContentHash":"bbb","source":"markdown","sessionID":"notes-session"}"#
            .to_string(),
    );
    mem_store::vector::insert_vector(db.as_ref(), &natural)
        .await
        .expect("insert adversarial folder row");
    assert_eq!(
        get_memories_by_session_id(db.as_ref(), "notes-session")
            .await
            .expect("predicate")
            .len(),
        1,
        "an explicit sessionID makes a folder row reachable"
    );

    // 3. The near-miss: the folder path CONTAINS the session id. The exact
    //    pattern must not match it; a naive substring LIKE would.
    natural.id = "md-c".to_string();
    natural.metadata = Some(
        r#"{"markdownRelPath":"notes/sess-188.md","markdownContentHash":"ccc","source":"markdown"}"#
            .to_string(),
    );
    mem_store::vector::insert_vector(db.as_ref(), &natural)
        .await
        .expect("insert near-miss folder row");

    let exact = get_memories_by_session_id(db.as_ref(), "sess-188")
        .await
        .expect("exact predicate")
        .len();
    assert_eq!(exact, 0, "the exact quoted pattern does not match the path");
    let naive = query_one(
        db.as_ref(),
        "SELECT COUNT(*) AS count FROM memories WHERE metadata LIKE ?",
        vec![Value::Text("%sess-188%".to_string())],
    )
    .await
    .expect("naive count")
    .and_then(|row| row.i64("count"))
    .unwrap_or(-1);
    assert!(
        naive > 0,
        "a naive substring LIKE WOULD match the near-miss path, so the exact pattern is load-bearing"
    );

    let rows = db
        .query(
            "SELECT id, session_id, metadata FROM memories ORDER BY id",
            Vec::new(),
        )
        .await
        .expect("read the three shapes");
    let mut report = format!("exact_sess188_matches={exact}\nnaive_substring_matches={naive}\n");
    for row in rows {
        report.push_str(&format!(
            "id={} session_id={:?} metadata={}\n",
            row.text("id").unwrap_or_default(),
            row.text("session_id"),
            row.text("metadata").unwrap_or_default(),
        ));
    }
    fs::write(raw_path("markdown.txt"), report).expect("write markdown.txt");
}

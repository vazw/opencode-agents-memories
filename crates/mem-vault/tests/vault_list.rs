//! W8d — `VaultStore::list`, the keyset-paged metadata read.
//!
//! The store selects a projection that never carries the payload: identity,
//! provenance, timestamps and a byte count. Paging is keyset on
//! `(created_at, content_hash)` descending, so a row inserted above the
//! cursor between two pages can neither be skipped nor repeated.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mem_store::config::StoreConfig;
use mem_store::db::Value;
use mem_vault::{VaultCursor, VaultEntry, VaultError, VaultStore};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const SCOPE: &str = "0123456789abcdef";
const CIPHER: &str = "aes256gcm";

/// The tie fixture's rows share this `created_at`: far above any `put`-created
/// row (`now_millis()` is epoch milliseconds, ~1.7e12), and `+ 1` stays in
/// `i64` range for the created-at arm.
const TIE_AT: i64 = i64::MAX - 10;
const TIE_HI: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
const TIE_LO: &str = "0000000000000000000000000000000000000000000000000000000000000001";

fn scratch_root(label: &str) -> PathBuf {
    let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "mem-vault-{label}-{}-{counter}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the scratch root");
    dir
}

fn store_config(dir: &Path, enabled: bool, key: Option<&str>) -> StoreConfig {
    StoreConfig {
        storage_path: dir.to_path_buf(),
        embedding_dimensions: 8,
        embedding_model: "test-model".to_string(),
        max_vectors_per_shard: 1000,
        container_tag_prefix: "opencode".to_string(),
        database_encryption_enabled: enabled,
        database_encryption_cipher: CIPHER.to_string(),
        database_encryption_key: key.map(str::to_string),
        allow_unguarded_open: false,
    }
}

/// `put` one row and answer its hash. A millisecond of idle time between puts
/// keeps `created_at` distinct; the tie case seeds its own rows instead.
async fn put_row(store: &VaultStore, body: &[u8]) -> String {
    store
        .put(
            SCOPE,
            VaultEntry {
                content: body.to_vec(),
                mime_type: Some("text/plain".to_string()),
                source_ref: "manual:test".to_string(),
                created_by: "agent".to_string(),
            },
        )
        .await
        .expect("put")
}

async fn settle() {
    mem_store::tokio::time::sleep(Duration::from_millis(5)).await;
}

fn hashes(rows: &[mem_vault::VaultListRow]) -> Vec<String> {
    rows.iter().map(|row| row.content_hash.clone()).collect()
}

fn entries_of(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("list the directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_list_is_newest_first() {
    let dir = scratch_root("list-newest");
    let store = VaultStore::new(store_config(&dir, true, None));
    let first = put_row(&store, b"older").await;
    settle().await;
    let second = put_row(&store, b"newer").await;

    let page = store.list(SCOPE, 10, None).await.expect("list");
    assert_eq!(
        hashes(&page.rows),
        vec![second.clone(), first.clone()],
        "newest first"
    );
    assert!(!page.has_more, "two rows read with a limit of ten");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_page_two_skips_a_row_inserted_above_the_cursor() {
    let dir = scratch_root("list-keyset");
    let store = VaultStore::new(store_config(&dir, true, None));
    let mut inserted = Vec::new();
    for body in [b"a".as_slice(), b"b", b"c", b"d"] {
        inserted.push(put_row(&store, body).await);
        settle().await;
    }

    let page_one = store.list(SCOPE, 2, None).await.expect("page one");
    assert!(page_one.has_more, "two of four rows read");
    let last = page_one.rows.last().expect("a row");
    let cursor = VaultCursor {
        created_at: last.created_at,
        content_hash: last.content_hash.clone(),
    };

    // A newer row lands between the pages: offset paging would shift it into
    // page two (or skip one), keyset paging cannot see it at all.
    let intruder = put_row(&store, b"intruder").await;

    let page_two = store.list(SCOPE, 2, Some(&cursor)).await.expect("page two");
    assert!(!page_two.has_more, "the remaining two rows fit");

    let seen: Vec<String> = hashes(&page_one.rows)
        .into_iter()
        .chain(hashes(&page_two.rows))
        .collect();
    assert_eq!(seen.len(), 4, "four distinct rows across the two pages");
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 4, "no hash repeats across pages: {seen:?}");
    assert!(
        !seen.contains(&intruder),
        "a row above the cursor is not returned by page two"
    );
    assert_eq!(
        seen.iter().filter(|hash| inserted.contains(hash)).count(),
        4,
        "every pre-existing row appears exactly once: {seen:?}"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_tied_rows_order_and_cursor_by_the_hash() {
    // The tie case owns its root and inserts nothing else, so `TIE_AT` cannot
    // collide with a `put`-created row. The store is built encryption-on:
    // `VaultStore::ready` refuses when encryption is off, and the seed writes
    // through that same opened handle.
    let dir = scratch_root("vault-list-tie");
    let store = VaultStore::new(store_config(
        &dir,
        true,
        Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"),
    ));
    let db = store.ready(SCOPE).await.expect("ready");
    // TIE_LO is inserted first, so the rowid order is the inverse of the
    // required order: `ORDER BY created_at DESC` alone returns [TIE_LO, TIE_HI].
    for (hash, body) in [(TIE_LO, b"tie-b".as_slice()), (TIE_HI, b"tie-a".as_slice())] {
        db.execute(
            "INSERT INTO vault_entries (content_hash, content, mime_type, source_ref, created_at, created_by) VALUES (?,?,?,?,?,?)",
            vec![
                Value::Text(hash.to_string()),
                Value::Blob(body.to_vec()),
                Value::Null,
                Value::Text("manual:test".into()),
                Value::Integer(TIE_AT),
                Value::Text("agent".into()),
            ],
        )
        .await
        .expect("seed the tie");
    }

    // Arm 1: the two-row page pins the second ORDER BY key.
    let page = store.list(SCOPE, 2, None).await.expect("tie page");
    assert_eq!(
        hashes(&page.rows),
        vec![TIE_HI.to_string(), TIE_LO.to_string()],
        "equal created_at orders by content_hash descending"
    );
    assert!(!page.has_more);

    // Arm 2: truncation keeps the required first row and reports more.
    let page = store.list(SCOPE, 1, None).await.expect("tie page one");
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].content_hash, TIE_HI);
    assert!(page.has_more, "one of two rows read");

    // Arm 3: the hash half of the predicate (`<`, not `<=`/`>=`).
    let page = store
        .list(
            SCOPE,
            1,
            Some(&VaultCursor {
                created_at: TIE_AT,
                content_hash: TIE_HI.to_string(),
            }),
        )
        .await
        .expect("after TIE_HI");
    assert_eq!(
        hashes(&page.rows),
        vec![TIE_LO.to_string()],
        "a cursor at (TIE_AT, TIE_HI) resumes at TIE_LO"
    );

    // Arm 4: the cursor's own row is excluded.
    let page = store
        .list(
            SCOPE,
            1,
            Some(&VaultCursor {
                created_at: TIE_AT,
                content_hash: TIE_LO.to_string(),
            }),
        )
        .await
        .expect("after TIE_LO");
    assert!(page.rows.is_empty(), "the cursor-equal row is not returned");
    assert!(!page.has_more);

    // Arm 5: a strictly newer created_at short-circuits the pair.
    let page = store
        .list(
            SCOPE,
            1,
            Some(&VaultCursor {
                created_at: TIE_AT + 1,
                content_hash: TIE_LO.to_string(),
            }),
        )
        .await
        .expect("above both ties");
    assert_eq!(
        hashes(&page.rows),
        vec![TIE_HI.to_string()],
        "created_at alone admits TIE_HI even though the hash half would exclude it"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_has_more_is_exact_at_the_boundary() {
    let dir = scratch_root("list-boundary");
    let store = VaultStore::new(store_config(&dir, true, None));
    put_row(&store, b"one").await;
    settle().await;
    put_row(&store, b"two").await;

    let page = store.list(SCOPE, 2, None).await.expect("list");
    assert_eq!(page.rows.len(), 2);
    assert!(
        !page.has_more,
        "a full page is not `has_more`: two rows at a limit of two"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_list_clamps_the_limit_at_the_store() {
    let dir = scratch_root("list-clamp");
    let store = VaultStore::new(store_config(&dir, true, None));
    for body in [b"a".as_slice(), b"b", b"c"] {
        put_row(&store, body).await;
        settle().await;
    }

    let page = store.list(SCOPE, 0, None).await.expect("list");
    assert_eq!(page.rows.len(), 1, "a zero limit clamps up to one row");
    assert!(page.has_more, "two of three rows remain");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_list_on_a_scope_with_no_vault_creates_nothing() {
    let dir = scratch_root("list-no-vault");
    let store = VaultStore::new(store_config(&dir, true, None));
    let before = entries_of(&dir);

    let page = store.list(SCOPE, 10, None).await.expect("list");
    assert!(page.rows.is_empty(), "an absent vault has no rows");
    assert!(!page.has_more);

    assert_eq!(before, entries_of(&dir), "a read creates nothing");
    assert!(!dir.join("vault").exists(), "no data directory");
    assert!(!dir.join("vault-keys").exists(), "no key directory");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_get_on_a_scope_with_no_vault_returns_none_and_creates_nothing() {
    let dir = scratch_root("get-no-vault");
    let store = VaultStore::new(store_config(&dir, true, None));
    let before = entries_of(&dir);

    let record = store.get(SCOPE, TIE_HI).await.expect("get");
    assert!(record.is_none(), "an absent vault has no entry");

    assert_eq!(before, entries_of(&dir), "a read creates nothing");
    assert!(!dir.join("vault").exists(), "no data directory");
    assert!(!dir.join("vault-keys").exists(), "no key directory");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_list_refuses_before_the_existence_probe_when_encryption_is_disabled() {
    let dir = scratch_root("list-encryption-off");
    let store = VaultStore::new(store_config(&dir, false, None));

    let error = store.list(SCOPE, 10, None).await.expect_err("must refuse");
    assert!(
        matches!(error, VaultError::EncryptionRequired),
        "encryption-off answers the refusal, never an empty page: {error:?}"
    );
    assert!(!dir.join("vault").exists());
    assert!(!dir.join("vault-keys").exists());
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_list_reports_size_bytes() {
    let dir = scratch_root("list-size");
    let store = VaultStore::new(store_config(&dir, true, None));
    // 1024 bytes: `substr(content,1,300)` would report 300 for a shorter
    // fixture, so the length has to come from the stored blob itself.
    let payload = vec![b'x'; 1024];
    let hash = put_row(&store, &payload).await;

    let page = store.list(SCOPE, 10, None).await.expect("list");
    assert_eq!(page.rows.len(), 1);
    let row = &page.rows[0];
    assert_eq!(row.content_hash, hash);
    assert_eq!(row.size_bytes, 1024, "the row carries the byte count");
    assert_eq!(row.source_ref, "manual:test");
    assert_eq!(row.mime_type.as_deref(), Some("text/plain"));
    assert_eq!(row.created_by, "agent");
}

//! W8b — the vault purge erasure surface (ADR-0012 D-13, D-15).
//!
//! Covers the scope probes, the row counts with a same-open read-back, the
//! no-create skip and the encryption refusal. The bridge leg that calls these
//! lives in `crates/mem-bridge/tests/purge_vault.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mem_store::config::StoreConfig;
use mem_vault::scopes;
use mem_vault::{VaultEntry, VaultEraseOutcome, VaultEraseReport, VaultError, VaultStore};

const SCOPE: &str = "0123456789abcdef";
const OTHER_SCOPE: &str = "fedcba9876543210";
const CIPHER: &str = "aes256gcm";
const REF: &str = "session:project-a:session-a:agent-a";
const OTHER_REF: &str = "session:project-a:session-b:agent-a";

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn scratch_root(label: &str) -> PathBuf {
    let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "mem-vault-erase-{label}-{}-{counter}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the scratch root");
    dir
}

fn store_config(dir: &Path, enabled: bool) -> StoreConfig {
    StoreConfig {
        storage_path: dir.to_path_buf(),
        embedding_dimensions: 8,
        embedding_model: "test-model".to_string(),
        max_vectors_per_shard: 1000,
        container_tag_prefix: "opencode".to_string(),
        database_encryption_enabled: enabled,
        database_encryption_cipher: CIPHER.to_string(),
        database_encryption_key: None,
        allow_unguarded_open: false,
    }
}

fn entry(content: &str, source_ref: &str) -> VaultEntry {
    VaultEntry {
        content: content.as_bytes().to_vec(),
        mime_type: None,
        source_ref: source_ref.to_string(),
        created_by: "test".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Scope probes (D-15)
// ---------------------------------------------------------------------------

#[test]
fn test_enumerate_scopes_reports_only_present_valid_scopes() {
    // Three directories: one with a database (listed), one valid name with no
    // database (not listed), one invalid name with a database (not listed).
    let dir = scratch_root("enumerate");
    let with_db = dir.join("vault").join(SCOPE);
    std::fs::create_dir_all(&with_db).expect("db scope dir");
    std::fs::write(with_db.join("vault.db"), b"ciphertext").expect("db file");
    std::fs::create_dir_all(dir.join("vault").join(OTHER_SCOPE)).expect("db-less scope dir");
    let invalid = dir.join("vault").join("notahash");
    std::fs::create_dir_all(&invalid).expect("invalid scope dir");
    std::fs::write(invalid.join("vault.db"), b"ciphertext").expect("invalid db file");

    assert_eq!(
        scopes::enumerate_scopes(&dir).expect("enumerate"),
        vec![SCOPE.to_string()],
        "only a valid-hash directory holding vault.db is a present scope"
    );

    // A root with no vault/ directory has no scopes, and is not an error.
    let empty = scratch_root("enumerate-absent");
    assert!(
        scopes::enumerate_scopes(&empty)
            .expect("absent vault dir")
            .is_empty()
    );

    assert!(scopes::is_valid_scope(SCOPE));
    assert!(!scopes::is_valid_scope("notahash"));
    assert!(
        !scopes::is_valid_scope("0123456789ABCDEF"),
        "lowercase only"
    );
    assert!(!scopes::is_valid_scope("0123456789abcde"), "15 characters");
}

// ---------------------------------------------------------------------------
// `VaultStore::erase` (D-13)
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_erase_reports_counts_and_a_zero_read_back() {
    let dir = scratch_root("erase-counts");
    let store = VaultStore::new(store_config(&dir, true));
    let first = store.put(SCOPE, entry("one", REF)).await.expect("put one");
    let second = store.put(SCOPE, entry("two", REF)).await.expect("put two");
    let third = store
        .put(SCOPE, entry("three", OTHER_REF))
        .await
        .expect("put other");

    let outcome = store.erase(SCOPE, REF).await.expect("erase");
    let report = match outcome {
        VaultEraseOutcome::Ran(report) => report,
        VaultEraseOutcome::SkippedNoDatabase => panic!("a present scope must run"),
    };
    assert_eq!(
        (report.matched, report.erased, report.remaining),
        (2, 2, 0),
        "two matching rows, two erased, zero left on the same open handle"
    );

    assert!(store.get(SCOPE, &first).await.expect("get").is_none());
    assert!(store.get(SCOPE, &second).await.expect("get").is_none());
    assert!(
        store.get(SCOPE, &third).await.expect("get").is_some(),
        "another session's row is untouched"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_erase_leaves_rows_of_another_source_ref() {
    let dir = scratch_root("erase-predicate");
    let store = VaultStore::new(store_config(&dir, true));
    let a_one = store.put(SCOPE, entry("a1", REF)).await.expect("put a1");
    let a_two = store.put(SCOPE, entry("a2", REF)).await.expect("put a2");
    let b_one = store
        .put(SCOPE, entry("b1", OTHER_REF))
        .await
        .expect("put b1");

    let outcome = store.erase(SCOPE, REF).await.expect("erase");
    assert!(matches!(
        outcome,
        VaultEraseOutcome::Ran(VaultEraseReport {
            matched: 2,
            erased: 2,
            remaining: 0
        })
    ));

    assert!(store.get(SCOPE, &a_one).await.expect("get").is_none());
    assert!(store.get(SCOPE, &a_two).await.expect("get").is_none());
    assert!(
        store.get(SCOPE, &b_one).await.expect("get").is_some(),
        "the predicate is the bound source_ref, not the whole table"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_erase_skips_an_absent_scope_without_creating_it() {
    let dir = scratch_root("erase-absent");
    let store = VaultStore::new(store_config(&dir, true));

    let outcome = store.erase(SCOPE, REF).await.expect("erase");
    assert!(matches!(outcome, VaultEraseOutcome::SkippedNoDatabase));
    assert!(
        !dir.join("vault").join(SCOPE).exists(),
        "a purge never creates the scope directory"
    );
    assert!(
        !dir.join("vault-keys").join(format!("{SCOPE}.key")).exists(),
        "a purge never mints a key"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_erase_refuses_when_encryption_is_disabled() {
    // The database really exists (written under encryption) and the second
    // store's config disables encryption: `ready` must refuse before any key
    // read or connection.
    let dir = scratch_root("erase-disabled");
    let enabled = VaultStore::new(store_config(&dir, true));
    let hash = enabled
        .put(SCOPE, entry("ciphertext", REF))
        .await
        .expect("put");

    let disabled = VaultStore::new(store_config(&dir, false));
    let error = disabled
        .erase(SCOPE, REF)
        .await
        .expect_err("an encryption-disabled store must refuse");
    assert!(
        matches!(&error, VaultError::EncryptionRequired),
        "expected EncryptionRequired, got {error:?}"
    );
    assert!(
        enabled.get(SCOPE, &hash).await.expect("get").is_some(),
        "a refused erase deletes nothing"
    );
}

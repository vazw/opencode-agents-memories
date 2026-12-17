//! W8d — the production `VaultPort` adapter over a real `VaultStore`.
//!
//! The adapter is the only bridge between `mem-web` (which may not depend on
//! `mem-vault`) and the vault. These cases pin the three mappings that matter:
//! the encryption refusal answers its own variant (not `Store`), the display
//! cap is strict (`>`), and a final page never carries a cursor.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mem_store::config::StoreConfig;
use mem_vault::{VaultEntry, VaultStore};
use mem_web::api::ports::PortError;
use opencode_agents_memory::vault_port::vault_port;

mod common;

static COUNTER: AtomicU64 = AtomicU64::new(0);

const SCOPE: &str = "0123456789abcdef";
const CIPHER: &str = "aes256gcm";
/// The display cap the adapter applies (4 MiB of raw entry bytes).
const CAP: usize = 4 * 1024 * 1024;

fn scratch_root(label: &str) -> PathBuf {
    common::sweep_once();
    let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vault-port-{label}-{}-{counter}",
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

async fn put(store: &VaultStore, body: &[u8]) -> String {
    store
        .put(
            SCOPE,
            VaultEntry {
                content: body.to_vec(),
                mime_type: Some("application/octet-stream".to_string()),
                source_ref: "manual:test".to_string(),
                created_by: "agent".to_string(),
            },
        )
        .await
        .expect("put")
}

#[tokio::test]
async fn test_vault_port_maps_encryption_refusal_to_its_own_variant() {
    let dir = scratch_root("encryption-off");
    let store = Arc::new(VaultStore::new(store_config(&dir, false)));
    let port = vault_port(store);

    let error = port
        .list(SCOPE, 10, None)
        .await
        .expect_err("an encryption-off store must refuse");
    assert!(
        matches!(error, PortError::VaultEncryptionDisabled),
        "the refusal is its own variant, not a generic store fault: {error:?}"
    );
}

#[tokio::test]
async fn test_vault_port_base64_round_trips_binary_content() {
    let dir = scratch_root("binary");
    let store = Arc::new(VaultStore::new(store_config(&dir, true)));
    let payload = [0xff_u8, 0x00, 0xfe];
    let hash = put(&store, &payload).await;
    let port = vault_port(store);

    let detail = port
        .open(SCOPE, &hash)
        .await
        .expect("open")
        .expect("the row is held");
    let decoded = STANDARD
        .decode(&detail.content_base64)
        .expect("the payload is base64");
    assert_eq!(
        decoded, payload,
        "the bytes survive the wire exactly (a lossy UTF-8 decode would not)"
    );
}

#[tokio::test]
async fn test_vault_detail_body_carries_the_stored_hash() {
    let dir = scratch_root("hash");
    let store = Arc::new(VaultStore::new(store_config(&dir, true)));
    let hash = put(&store, b"payload").await;
    let port = vault_port(store);

    let detail = port
        .open(SCOPE, &hash)
        .await
        .expect("open")
        .expect("the row is held");
    assert_eq!(
        detail.entry.hash, hash,
        "the DTO carries the store's id, not the request argument"
    );
}

#[tokio::test]
async fn test_vault_port_accepts_exactly_the_cap() {
    let dir = scratch_root("cap");
    let store = Arc::new(VaultStore::new(store_config(&dir, true)));
    let hash = put(&store, &vec![b'x'; CAP]).await;
    let port = vault_port(store);

    let detail = port
        .open(SCOPE, &hash)
        .await
        .expect("the cap is inclusive")
        .expect("the row is held");
    assert_eq!(
        STANDARD
            .decode(&detail.content_base64)
            .expect("base64")
            .len(),
        CAP,
        "a 4 MiB entry is served in full (`>=` would have refused it)"
    );
}

#[tokio::test]
async fn test_vault_port_caps_the_detail_bytes() {
    let dir = scratch_root("over-cap");
    let store = Arc::new(VaultStore::new(store_config(&dir, true)));
    let hash = put(&store, &vec![b'x'; CAP + 1]).await;
    let port = vault_port(store);

    let error = port
        .open(SCOPE, &hash)
        .await
        .expect_err("one byte over the cap refuses");
    assert!(
        matches!(error, PortError::VaultEntryTooLarge),
        "the cap answers its own variant: {error:?}"
    );

    let page = port.list(SCOPE, 50, None).await.expect("list");
    assert_eq!(page.entries.len(), 1, "the row is still listed");
    assert_eq!(
        page.entries[0].size_bytes,
        (CAP + 1) as i64,
        "the refusal does not hide the row or its byte count"
    );
}

#[tokio::test]
async fn test_vault_port_answers_an_empty_page_for_an_absent_vault() {
    let dir = scratch_root("absent");
    let store = Arc::new(VaultStore::new(store_config(&dir, true)));
    let port = vault_port(store);

    let page = port.list(SCOPE, 50, None).await.expect("list");
    assert!(page.entries.is_empty(), "an absent vault has no rows");
    assert!(!page.has_more);
    assert!(page.next_cursor.is_none());
}

#[tokio::test]
async fn test_vault_port_emits_no_cursor_on_a_final_page() {
    let dir = scratch_root("cursor");
    let store = Arc::new(VaultStore::new(store_config(&dir, true)));
    put(&store, b"one").await;
    let port = vault_port(store.clone());

    let page = port.list(SCOPE, 50, None).await.expect("list");
    assert!(!page.has_more, "one row read with a limit of fifty");
    assert!(
        page.next_cursor.is_none(),
        "a final page carries no cursor: {:?}",
        page.next_cursor
    );

    mem_store::tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    put(&store, b"two").await;
    mem_store::tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    put(&store, b"three").await;

    let page = port.list(SCOPE, 1, None).await.expect("list");
    assert!(page.has_more, "one of three rows read");
    let cursor = page.next_cursor.expect("a non-final page carries a cursor");
    assert_eq!(
        cursor.hash, page.entries[0].hash,
        "the cursor names the last row of the page"
    );
}

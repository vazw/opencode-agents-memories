//! The markdown backend's production adapter over a REAL store (blueprint
//! 20261208-1103-markdown-vault-r5, Step 6).
//!
//! `ProductionMarkdown` is the root-crate bridge between
//! `mem_portability::markdown::Reconciler` and the two REST seams
//! (`MarkdownPort`). This suite proves the folder's notes land as `memories`
//! rows carrying `metadata.markdownRelPath` — and that a second pass embeds
//! nothing — over a real `ShardManager`, not a fake `FactStore`.

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mem_embed::embedder::{BoxFuture, Embedder};
use mem_embed::error::EmbedError;
use mem_portability::facts::FactStore;
use mem_portability::markdown::MarkdownError;
use mem_store::config::StoreConfig;
use mem_store::connection::ConnectionManager;
use mem_store::platform::{Platform, SystemProcessProbe};
use mem_store::shard_manager::ShardManager;
use mem_web::api::ports::{MarkdownPort, MarkdownPortError};
use mem_web::api::store_adapter::ProductionFacts;
use opencode_agents_memory::markdown_port::markdown_port;

const TAG: &str = "probe_project_a1b2c3d4e5f60012";
const DIMENSIONS: u32 = 4;

/// A dropped temp directory.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "opencode-markdown-index-{label}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A deterministic 4-dim embedder: the adapter re-embeds on insert only.
struct FakeEmbedder;

impl Embedder for FakeEmbedder {
    fn warmup(&self) -> BoxFuture<'_, Result<(), EmbedError>> {
        Box::pin(async { Ok(()) })
    }

    fn embed(&self, _text: &str) -> BoxFuture<'_, Result<Vec<f32>, EmbedError>> {
        Box::pin(async { Ok(vec![1.0, 0.0, 0.0, 0.0]) })
    }
}

/// One storage root plus the notes folder the adapter indexes.
struct Rig {
    storage: TempDir,
    notes: TempDir,
    shards: Arc<ShardManager>,
}

impl Rig {
    async fn new(label: &str) -> Self {
        let storage = TempDir::new(label);
        let notes = TempDir::new(&format!("{label}-notes"));
        let config = StoreConfig {
            storage_path: storage.path().to_path_buf(),
            embedding_dimensions: DIMENSIONS,
            embedding_model: "probe-embed-model".to_string(),
            max_vectors_per_shard: 1000,
            container_tag_prefix: "probe".to_string(),
            database_encryption_enabled: false,
            database_encryption_cipher: "aes256gcm".to_string(),
            database_encryption_key: None,
            allow_unguarded_open: false,
        };
        let connections = Arc::new(ConnectionManager::new(
            storage.path().to_path_buf(),
            config.clone(),
            Platform::current(),
            Arc::new(mem_store::db::turso_connect_factory()),
        ));
        let shards = Arc::new(ShardManager::new(
            storage.path().to_path_buf(),
            config,
            connections,
            Arc::new(SystemProcessProbe),
            None,
        ));
        Self {
            storage,
            notes,
            shards,
        }
    }

    fn port(&self, enabled: bool) -> Arc<dyn MarkdownPort> {
        markdown_port(
            self.shards.clone(),
            Arc::new(FakeEmbedder) as Arc<dyn Embedder>,
            self.notes.path().to_path_buf(),
            enabled,
        )
    }

    /// Writes one note, creating its parent directory.
    fn write_note(&self, rel_path: &str, body: &str) {
        let path = self.notes.path().join(rel_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create the note's directory");
        }
        std::fs::write(path, body).expect("write the note");
    }
}

#[tokio::test]
async fn test_reconcile_writes_rows_only_for_notes() {
    let rig = Rig::new("rows").await;
    rig.write_note("alpha.md", "---\nid: note-alpha\n---\nAlpha body.");
    rig.write_note("beta.md", "Beta body.");
    rig.write_note("gamma.md", "Gamma body.");
    rig.write_note("notes/delta.md", "Delta body.");
    rig.write_note("notes/deep/epsilon.md", "Epsilon body.");
    // Not a note: never indexed.
    rig.write_note("readme.txt", "not a note");

    let port = rig.port(true);
    let report = port
        .reindex(TAG, None)
        .await
        .expect("the first pass indexes the folder");
    assert_eq!(report.scanned, 5, "only `.md` files are notes");
    assert_eq!(report.upserted, 5);
    assert_eq!(report.unchanged, 0);
    assert_eq!(report.deleted, 0, "report-only never deletes");
    assert!(
        report.missing_on_disk.is_empty(),
        "a fresh folder has no vanished notes"
    );
    assert_eq!(report.confirmation, None);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let rows = ProductionFacts::new(rig.shards.clone())
        .list_memories(TAG)
        .await
        .expect("the real store lists the container");
    assert_eq!(rows.len(), 5, "one row per note, no more");
    let mut rel_paths: Vec<String> = rows
        .iter()
        .map(|row| {
            row.metadata
                .as_ref()
                .and_then(|metadata| metadata.get("markdownRelPath"))
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    rel_paths.sort();
    assert_eq!(
        rel_paths,
        vec![
            "alpha.md".to_string(),
            "beta.md".to_string(),
            "gamma.md".to_string(),
            "notes/deep/epsilon.md".to_string(),
            "notes/delta.md".to_string(),
        ],
        "every row carries its exact root-relative path"
    );

    // A second pass embeds nothing and upserts nothing.
    let second = port.reindex(TAG, None).await.expect("the second pass runs");
    assert_eq!(second.upserted, 0);
    assert_eq!(second.unchanged, 5);
    assert_eq!(second.deleted, 0);

    let status = port.status(TAG).await.expect("status reads");
    assert!(status.enabled);
    assert_eq!(status.file_count, 5);
    assert_eq!(status.indexed_count, 5);
    assert_eq!(status.missing_count, 0);
    assert!(!status.watcher_active, "the backend polls");

    drop(rig.storage);
}

#[tokio::test]
async fn test_a_disabled_port_answers_enabled_false_and_never_writes() {
    let rig = Rig::new("disabled").await;
    rig.write_note("alpha.md", "Alpha body.");

    let port = rig.port(false);
    let status = port.status(TAG).await.expect("status reads while off");
    assert!(!status.enabled);
    assert!(!status.watcher_active);
    assert_eq!(status.file_count, 0);
    assert_eq!(status.indexed_count, 0);
    assert_eq!(status.missing_count, 0);
    assert_eq!(status.path, None);

    let refused = port.reindex(TAG, None).await;
    assert!(
        matches!(
            refused,
            Err(MarkdownPortError::Markdown(MarkdownError::NotEnabled))
        ),
        "a disabled backend refuses reindex as a business answer, not a 501"
    );

    let rows = ProductionFacts::new(rig.shards.clone())
        .list_memories(TAG)
        .await
        .expect("the real store lists the container");
    assert!(rows.is_empty(), "a disabled backend writes nothing");
}

//! `VaultStore` — the owner of one per-scope encrypted `vault.db`.
//!
//! W8a opens the content surface on top of the W7.2 open path: the fail-closed
//! open, per-scope key custody and v1 schema remain, and the crate ships the
//! content write/read path — `VaultStore::put` and `VaultStore::get` — with a
//! cached `KeyHex` per scope, content-addressed ids derived from that key, and
//! `VaultEntry`/`VaultRecord`. W8b adds `VaultStore::erase`, the purge
//! erasure leg's only writer: it deletes rows by `source_ref` and re-counts
//! the same predicate on the same open handle. Rekey and `recover_rekey` are
//! **W8c**.
//!
//! The store takes **one** [`StoreConfig`] and every derived path descends
//! from its `storage_path`; there is no second root that could disagree
//! (ADR-0012 D-1).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mem_store::config::StoreConfig;
use mem_store::connection::ConnectionManager;
use mem_store::db::{ConnectFactory, DbHandle, query_one, turso_connect_factory};
use mem_store::error::StoreError;
use mem_store::platform::Platform;
use mem_store::schema_migrations::{MigrationOptions, apply_schema_migrations};
use mem_store::tokio::sync::OnceCell;

use crate::VaultError;
use crate::entry::{VaultCursor, VaultEntry, VaultListRow, VaultPage, VaultRecord};
use crate::key;

/// The migration label (tracing only).
pub(crate) const VAULT_MIGRATION_LABEL: &str = "vault";

/// Highest `vault.db` schema version this build knows (ADR-0021).
pub(crate) const VAULT_MAX_KNOWN: i64 = 1;

/// One metadata page, keyset-ordered by `(created_at, content_hash)` descending.
///
/// The second key makes the order total: `created_at` alone leaves equal-key
/// rows in engine-decided order, so paging across a tie could repeat or skip.
const LIST_VAULT_SQL: &str = "\
SELECT content_hash, source_ref, mime_type, created_at, created_by, length(content) AS size_bytes \
  FROM vault_entries \
 WHERE (?1 IS NULL OR created_at < ?1 OR (created_at = ?1 AND content_hash < ?2)) \
  ORDER BY created_at DESC, content_hash DESC \
  LIMIT ?3";

/// One scope's erase outcome (ADR-0012 D-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultEraseOutcome {
    /// The scope holds no database: nothing was opened, created or deleted.
    SkippedNoDatabase,
    /// The scope's database was opened and the predicate was deleted.
    Ran(VaultEraseReport),
}

/// The counts one `erase` observed, all from the same open handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultEraseReport {
    /// Rows matching the predicate before the delete.
    pub matched: i64,
    /// `matched - remaining`: the rows the delete actually removed.
    pub erased: i64,
    /// Rows still matching the predicate after the delete.
    pub remaining: i64,
}

/// One scope's lazy state: one manager (hence one key) and one open handle.
///
/// The manager is created **inside** its cell, so the key is minted exactly
/// once per scope even under concurrent opens, and a failure at a later step
/// is retried rather than cached (deviation 6).
#[derive(Default)]
struct ScopeState {
    manager: OnceCell<ConnectionManager>,
    handle: OnceCell<DbHandle>,
    key: std::sync::OnceLock<key::KeyHex>,
}

/// The vault store over one storage root.
///
/// # Why one manager per scope
///
/// A [`ConnectionManager`] owns one [`StoreConfig`], hence one key, and caches
/// handles by path. Sharing one across scopes does not fail loudly: it
/// encrypts a *fresh* file with the wrong scope's key — silent, unrecoverable
/// corruption. The map below is therefore load-bearing, not an optimisation.
pub struct VaultStore {
    config: StoreConfig,
    storage_path: PathBuf,
    factory: Arc<dyn ConnectFactory>,
    scopes: Mutex<HashMap<String, Arc<ScopeState>>>,
}

impl VaultStore {
    /// Production constructor over the real turso factory.
    pub fn new(config: StoreConfig) -> Self {
        Self::with_factory(config, Arc::new(turso_connect_factory()))
    }

    /// Constructor with an injected [`ConnectFactory`] (test seam, mirroring
    /// `mem-facts`).
    pub fn with_factory(config: StoreConfig, factory: Arc<dyn ConnectFactory>) -> Self {
        let storage_path = config.storage_path.clone();
        Self {
            config,
            storage_path,
            factory,
            scopes: Mutex::new(HashMap::new()),
        }
    }

    /// The storage root every vault path descends from.
    pub fn storage_path(&self) -> &Path {
        &self.storage_path
    }

    /// `{storage_root}/vault-keys/{scope}.key`.
    pub fn key_path(&self, scope: &str) -> Result<PathBuf, VaultError> {
        key::key_path_for(&self.storage_path, scope)
    }

    /// `{storage_root}/vault/{scope}/vault.db`.
    pub fn db_path(&self, scope: &str) -> Result<PathBuf, VaultError> {
        key::db_path_for(&self.storage_path, scope)
    }

    /// `{storage_root}/vault/{scope}/.vault-encrypted-v1`.
    pub fn marker_path(&self, scope: &str) -> Result<PathBuf, VaultError> {
        key::marker_path_for(&self.storage_path, scope)
    }

    /// Opens (and on a fresh scope creates) the scope's vault, applying the v1
    /// schema. Idempotent per scope.
    ///
    /// # The fail-closed order (ADR-0012 D-3) *is* the contract
    ///
    /// 1. validate the scope (no disk touched);
    /// 2. refuse when encryption is disabled — **before** any directory, key
    ///    read, connection or per-scope state, so a refused open leaves no
    ///    trace on disk and cannot be healed by a second call;
    /// 3. resolve the three paths (each validated and contained);
    /// 4. initialise the scope's key material and manager once;
    /// 5. ensure the marker, then open, then apply the v1 schema.
    pub async fn ready(&self, scope: &str) -> Result<DbHandle, VaultError> {
        key::validate_scope(scope)?;
        if !self.config.database_encryption_enabled {
            return Err(VaultError::EncryptionRequired);
        }
        let key_path = self.key_path(scope)?;
        let db_path = self.db_path(scope)?;
        let marker_path = self.marker_path(scope)?;
        let scope_dir = key::vault_scope_dir(&self.storage_path, scope)?;

        // The guard is released at the end of this block — never held across
        // an await, and never held while minting or opening.
        let state = {
            // scopes: per-scope key material plus the manager built from it (ADR-0013 D-2 D2-b)
            let mut scopes = self.scopes.lock().map_err(|_| VaultError::LockPoisoned {
                lock: "scopes",
                operation: "ready",
            })?;
            Arc::clone(
                scopes
                    .entry(scope.to_owned())
                    .or_insert_with(|| Arc::new(ScopeState::default())),
            )
        };

        // Resolve key material first, cache it in the scope state (ignore a
        // set failure = already populated), then build the manager from the
        // cached hex. `ensure_key_material` is idempotent on an existing file
        // (Reused), so re-running it on a retry is safe.
        let material = key::ensure_key_material(&key_path, &db_path, &marker_path)?;
        let _ = state.key.set(material.hex.clone());
        tracing::debug!(mint_path = ?material.path, "vault key material resolved");

        let manager = state
            .manager
            .get_or_try_init(|| async {
                let cached = state.key.get().cloned().ok_or(VaultError::InvalidKeyHex)?;
                Ok::<ConnectionManager, VaultError>(self.build_manager(&cached))
            })
            .await?;

        let handle = state
            .handle
            .get_or_try_init(|| async {
                let cipher = self.config.database_encryption_cipher.clone();
                key::ensure_marker(&marker_path, &scope_dir, &cipher)?;
                let db = manager.get_connection(&db_path).await?;
                let options = MigrationOptions {
                    db_path: Some(db_path.clone()),
                    label: VAULT_MIGRATION_LABEL,
                    max_known: VAULT_MAX_KNOWN,
                };
                // Vault's set is v1-only today, so no backup arises; the proof
                // and settle keep the site honest for a future v2 (issue 46.4).
                let root = manager.exclusive_root();
                match apply_schema_migrations(
                    db.as_ref(),
                    &crate::schema::vault_migrations(),
                    &options,
                    root.as_ref(),
                )
                .await
                {
                    Ok(_) => Ok::<DbHandle, VaultError>(db),
                    Err(StoreError::MigrationRestorePending(pending)) => {
                        let original = pending.original().clone();
                        match pending.restore(manager, db).await {
                            Ok(()) => Err(original.into()),
                            Err(restore_error) => Err(restore_error.into()),
                        }
                    }
                    Err(error) => Err(error.into()),
                }
            })
            .await?;
        Ok(handle.clone())
    }

    /// The applied schema version. Note: this **creates** a vault on a fresh
    /// scope — `ready` is the only open path, and a read-only variant could not
    /// work without the key anyway.
    pub async fn schema_version(&self, scope: &str) -> Result<i64, VaultError> {
        let db = self.ready(scope).await?;
        let row = query_one(db.as_ref(), "PRAGMA user_version", Vec::new()).await?;
        Ok(row.and_then(|row| row.i64("user_version")).unwrap_or(0))
    }

    pub async fn put(&self, scope: &str, entry: VaultEntry) -> Result<String, VaultError> {
        // Validate created_by (non-empty after trim).
        if entry.created_by.trim().is_empty() {
            return Err(VaultError::InvalidEntry {
                field: "created_by",
            });
        }
        // Validate source_ref unconditionally.
        let trimmed = entry.source_ref.trim();
        if trimmed.is_empty() || entry.source_ref.contains('\u{0}') || entry.source_ref.len() > 256
        {
            return Err(VaultError::InvalidEntry {
                field: "source_ref",
            });
        }

        let db = self.ready(scope).await?;

        // Read the cached KeyHex populated by ready().
        let state = {
            // scopes: a scope whose key state nobody validated must refuse, not continue (ADR-0013 D-2 D2-b)
            let scopes = self.scopes.lock().map_err(|_| VaultError::LockPoisoned {
                lock: "scopes",
                operation: "put",
            })?;
            scopes.get(scope).cloned()
        };
        let key = state
            .and_then(|state| state.key.get().cloned())
            .ok_or(VaultError::InvalidKeyHex)?;
        let content_hash = crate::hmac::keyed_content_hash(key.as_str(), &entry.content)?;

        // Normalize empty mime_type to NULL.
        let mime_type = match entry.mime_type {
            Some(value) if value.trim().is_empty() => None,
            other => other,
        };

        let created_at = crate::ids::now_millis();

        db.execute(
            "INSERT OR IGNORE INTO vault_entries (content_hash, content, mime_type, source_ref, created_at, created_by) VALUES (?,?,?,?,?,?)",
            vec![
                mem_store::db::Value::Text(content_hash.clone()),
                mem_store::db::Value::Blob(entry.content),
                mem_store::db::Value::from(mime_type),
                mem_store::db::Value::from(entry.source_ref),
                mem_store::db::Value::Integer(created_at),
                mem_store::db::Value::Text(entry.created_by),
            ],
        )
        .await?;

        Ok(content_hash)
    }

    pub async fn get(
        &self,
        scope: &str,
        content_hash: &str,
    ) -> Result<Option<VaultRecord>, VaultError> {
        // Same prologue as `list`: validate, refuse when encryption is
        // disabled, and answer an absent vault without opening it — `ready`
        // would mint the key and create the database on a read.
        let db_path = self.db_path(scope)?;
        if !self.config.database_encryption_enabled {
            return Err(VaultError::EncryptionRequired);
        }
        if !db_path.exists() {
            return Ok(None);
        }
        let db = self.ready(scope).await?;
        let rows = db
            .query(
                "SELECT content_hash, content, mime_type, source_ref, created_at, created_by FROM vault_entries WHERE content_hash = ?",
                vec![mem_store::db::Value::Text(content_hash.to_string())],
            )
            .await?;
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        let content = match row.get("content") {
            Some(mem_store::db::Value::Blob(bytes)) => bytes.clone(),
            _ => Vec::new(),
        };
        let record = VaultRecord {
            content_hash: row.text("content_hash").unwrap_or_default(),
            content,
            mime_type: row.text("mime_type"),
            source_ref: row.text("source_ref").unwrap_or_default(),
            created_at: row.i64("created_at").unwrap_or(0),
            created_by: row.text("created_by").unwrap_or_default(),
        };
        Ok(Some(record))
    }

    /// One metadata page of a scope's vault, newest first.
    ///
    /// The order is `validate_scope` → refuse when encryption is disabled →
    /// existence → open (ADR-0012 D-3): a read never mints key material, and a
    /// scope with no vault answers an empty page. The projection carries only
    /// metadata plus `length(content)`; the payload never leaves the file.
    pub async fn list(
        &self,
        scope: &str,
        limit: usize,
        cursor: Option<&VaultCursor>,
    ) -> Result<VaultPage, VaultError> {
        let db_path = self.db_path(scope)?;
        if !self.config.database_encryption_enabled {
            return Err(VaultError::EncryptionRequired);
        }
        if !db_path.exists() {
            return Ok(VaultPage {
                rows: Vec::new(),
                has_more: false,
            });
        }
        let limit = limit.clamp(1, 200);
        // Selecting `limit + 1` makes `has_more` exact at the boundary.
        let fetch = i64::try_from(limit + 1).unwrap_or(i64::MAX);
        let db = self.ready(scope).await?;
        let (bound_at, bound_hash) = match cursor {
            Some(cursor) => (
                mem_store::db::Value::Integer(cursor.created_at),
                mem_store::db::Value::Text(cursor.content_hash.clone()),
            ),
            None => (mem_store::db::Value::Null, mem_store::db::Value::Null),
        };
        let rows = db
            .query(
                LIST_VAULT_SQL,
                vec![bound_at, bound_hash, mem_store::db::Value::Integer(fetch)],
            )
            .await?;
        let mut page: Vec<VaultListRow> = rows
            .iter()
            .map(|row| VaultListRow {
                content_hash: row.text("content_hash").unwrap_or_default(),
                source_ref: row.text("source_ref").unwrap_or_default(),
                mime_type: row.text("mime_type"),
                created_at: row.i64("created_at").unwrap_or(0),
                created_by: row.text("created_by").unwrap_or_default(),
                size_bytes: row.i64("size_bytes").unwrap_or(0),
            })
            .collect();
        let has_more = page.len() > limit;
        page.truncate(limit);
        Ok(VaultPage {
            rows: page,
            has_more,
        })
    }

    /// Deletes every row whose `source_ref` equals `source_ref` in one scope,
    /// then re-counts the same predicate on the same open handle (ADR-0012
    /// D-13).
    ///
    /// # Order: existence, then open
    ///
    /// Unlike `get`/`list`, the existence check precedes `ready`: an absent
    /// scope has nothing to erase, answers [`VaultEraseOutcome::SkippedNoDatabase`],
    /// and must never be created (calling `ready` first would mint the key,
    /// marker and database — a purge that creates a vault is a new defect).
    ///
    /// # No duplicated encryption guard
    ///
    /// `erase` adds no encryption check of its own: `ready` already refuses
    /// with [`VaultError::EncryptionRequired`] before any key read or
    /// connection, and a second identical guard here could not be
    /// distinguished from it.
    ///
    /// # The read-back is the contract
    ///
    /// `matched` is a bound `COUNT(*)` before the `DELETE`, `remaining` the
    /// same count after it, and `erased = matched - remaining`. A delete that
    /// does nothing therefore moves `erased` and `remaining`, not only a
    /// separate boolean. The count and the delete share one open handle; the
    /// bridge holds its two locks around this call.
    pub async fn erase(
        &self,
        scope: &str,
        source_ref: &str,
    ) -> Result<VaultEraseOutcome, VaultError> {
        let db_path = self.db_path(scope)?;
        if !db_path.is_file() {
            return Ok(VaultEraseOutcome::SkippedNoDatabase);
        }
        let db = self.ready(scope).await?;
        let matched = Self::count_source_ref(&db, source_ref).await?;
        db.execute(
            "DELETE FROM vault_entries WHERE source_ref = ?",
            vec![mem_store::db::Value::Text(source_ref.to_string())],
        )
        .await?;
        let remaining = Self::count_source_ref(&db, source_ref).await?;
        Ok(VaultEraseOutcome::Ran(VaultEraseReport {
            matched,
            erased: matched.saturating_sub(remaining),
            remaining,
        }))
    }

    /// The bound row count for one `source_ref`, `0` when the projection is
    /// absent (never on a real delete path).
    async fn count_source_ref(db: &DbHandle, source_ref: &str) -> Result<i64, VaultError> {
        let row = query_one(
            db.as_ref(),
            "SELECT COUNT(*) AS matched FROM vault_entries WHERE source_ref = ?",
            vec![mem_store::db::Value::Text(source_ref.to_string())],
        )
        .await?;
        Ok(row.and_then(|row| row.i64("matched")).unwrap_or(0))
    }

    /// Builds the per-scope manager.
    ///
    /// The caller's `database_encryption_key` is **never forwarded**: the
    /// config clone carries only the validated `KeyHex`, so even `Some("")`
    /// from a caller cannot reach `mem-store`'s default-key branch.
    fn build_manager(&self, hex: &key::KeyHex) -> ConnectionManager {
        let mut config = self.config.clone();
        config.database_encryption_enabled = true;
        config.database_encryption_key = Some(hex.as_str().to_owned());
        ConnectionManager::new(
            self.storage_path.clone(),
            config,
            Platform::current(),
            std::sync::Arc::clone(&self.factory),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    /// A valid scope hash (16 lowercase hex) — the map lock is taken after
    /// validation and before any key work, so no key file is needed.
    const POISON_SCOPE: &str = "0123456789abcdef";

    // mem-vault has no direct `tokio` dependency (and this wave adds none), so
    // the test drives the future through the re-exported runtime builder.
    #[test]
    fn test_vault_ready_propagates_poisoned_scope_map() {
        let storage_path = PathBuf::from("/nonexistent/opencode-mem-vault-test");
        let config = StoreConfig {
            storage_path: storage_path.clone(),
            embedding_dimensions: 2,
            embedding_model: "test-model".to_string(),
            max_vectors_per_shard: 1000,
            container_tag_prefix: "opencode".to_string(),
            database_encryption_enabled: true,
            database_encryption_cipher: "aes256gcm".to_string(),
            database_encryption_key: None,
            allow_unguarded_open: false,
        };
        let store = VaultStore::new(config);
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = store.scopes.lock().expect("fresh lock");
            panic!("poison");
        }));
        assert!(store.scopes.is_poisoned(), "scope map must be poisoned");

        let runtime = mem_store::tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime builds");
        let error = runtime
            .block_on(store.ready(POISON_SCOPE))
            .err()
            .expect("a poisoned scope map must refuse the open");
        assert!(matches!(
            error,
            VaultError::LockPoisoned {
                lock: "scopes",
                operation: "ready",
            }
        ));
    }
}

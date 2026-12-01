//! The production `VaultPort` adapter (W8d).
//!
//! `mem-web` may not depend on `mem-vault` (`tests/workspace_deps.rs`), while
//! the root crate holds both edges. This module is the whole bridge: it maps a
//! `VaultStore`'s list/read results onto the wire DTOs and its two typed
//! refusals onto their own `PortError` variants.
//!
//! # The display cap
//!
//! A detail response is bounded by [`MAX_VAULT_DISPLAY_BYTES`] of **raw**
//! bytes, strictly (`>`), so an entry of exactly the cap is legal and one byte
//! over answers `413` instead of a truncated payload. The cap is fixed for
//! this slice; a configurable one would be a `vault.maxDisplayBytes` key.
//!
//! # Logging
//!
//! A `VaultError` other than the encryption refusal becomes
//! `PortError::Store(Display)`, whose Display contract (`mem-vault/src/lib.rs`)
//! carries a local filesystem path at most — never key material, never entry
//! content. That path reaches the operator's own stderr and is accepted.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mem_vault::{VaultCursor, VaultError, VaultListRow, VaultStore};
use mem_web::api::dto::{VaultCursorDto, VaultEntryDetailDto, VaultEntryDto, VaultListDto};
use mem_web::api::ports::{PortError, VaultPort};

/// The most raw entry bytes a detail response will carry.
const MAX_VAULT_DISPLAY_BYTES: usize = 4 * 1024 * 1024;

/// The vault-backed `VaultPort`.
pub struct ProductionVaultPort {
    store: Arc<VaultStore>,
}

/// Builds the production vault port over one store.
pub fn vault_port(store: Arc<VaultStore>) -> Arc<dyn VaultPort> {
    Arc::new(ProductionVaultPort { store })
}

/// One metadata row, wire-shaped.
fn entry_dto(row: VaultListRow) -> VaultEntryDto {
    VaultEntryDto {
        hash: row.content_hash,
        source_ref: row.source_ref,
        mime_type: row.mime_type,
        size_bytes: row.size_bytes,
        created_at: row.created_at,
        created_by: row.created_by,
    }
}

#[async_trait]
impl VaultPort for ProductionVaultPort {
    async fn list(
        &self,
        scope: &str,
        limit: usize,
        cursor: Option<VaultCursorDto>,
    ) -> Result<VaultListDto, PortError> {
        let cursor = cursor.map(|cursor| VaultCursor {
            created_at: cursor.created_at,
            content_hash: cursor.hash,
        });
        let page = self
            .store
            .list(scope, limit, cursor.as_ref())
            .await
            .map_err(port_error)?;
        let entries: Vec<VaultEntryDto> = page.rows.into_iter().map(entry_dto).collect();
        let next_cursor = if page.has_more {
            entries.last().map(|row| VaultCursorDto {
                created_at: row.created_at,
                hash: row.hash.clone(),
            })
        } else {
            None
        };
        Ok(VaultListDto {
            entries,
            has_more: page.has_more,
            next_cursor,
        })
    }

    async fn open(
        &self,
        scope: &str,
        hash: &str,
    ) -> Result<Option<VaultEntryDetailDto>, PortError> {
        let Some(record) = self.store.get(scope, hash).await.map_err(port_error)? else {
            return Ok(None);
        };
        if record.content.len() > MAX_VAULT_DISPLAY_BYTES {
            return Err(PortError::VaultEntryTooLarge);
        }
        let entry = VaultEntryDto {
            hash: record.content_hash,
            source_ref: record.source_ref,
            mime_type: record.mime_type,
            size_bytes: record.content.len() as i64,
            created_at: record.created_at,
            created_by: record.created_by,
        };
        Ok(Some(VaultEntryDetailDto {
            entry,
            content_base64: STANDARD.encode(&record.content),
        }))
    }
}

/// `EncryptionRequired` keeps its own variant; everything else is a store
/// fault whose Display is path-or-fixed text (never key material or content).
fn port_error(error: VaultError) -> PortError {
    match error {
        VaultError::EncryptionRequired => PortError::VaultEncryptionDisabled,
        other => PortError::Store(other.to_string()),
    }
}

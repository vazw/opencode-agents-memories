//! Vault content row types (W8a).
//!
//! `VaultEntry` is the *input* to [`crate::VaultStore::put`]: the caller
//! supplies content, mime type, provenance and authorship. It deliberately
//! carries **no `content_hash` field** — the store derives the identity from
//! its own cached `KeyHex`, so a caller can never name, forge or pre-compute
//! an id (ADR-0012 D-6). `VaultRecord` is what `get` returns and *does*
//! carry `content_hash`, because by then the store has authority over it.
//!
//! Provenance (`source_ref`) is required: absence is a compile error.

/// The input to [`crate::VaultStore::put`].
///
/// ```compile_fail
/// use mem_vault::VaultEntry;
/// let _ = VaultEntry {
///     content: Vec::new(),
///     mime_type: None,
///     source_ref: "manual:doctest".to_string(),
///     created_by: String::new(),
///     content_hash: String::new(),
/// };
/// ```
///
/// Absence of provenance is not representable: `source_ref` is required.
///
/// ```compile_fail
/// use mem_vault::VaultEntry;
/// let _ = VaultEntry {
///     content: Vec::new(),
///     mime_type: None,
///     source_ref: None,
///     created_by: String::new(),
/// };
/// ```
#[derive(Clone)]
pub struct VaultEntry {
    pub content: Vec<u8>,
    pub mime_type: Option<String>,
    pub source_ref: String,
    pub created_by: String,
}

/// One metadata-only row from [`crate::VaultStore::list`].
///
/// It carries no payload: only the identity, provenance, timestamp and the
/// stored byte count (`length(content)`), so a list page cannot leak content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultListRow {
    pub content_hash: String,
    pub source_ref: String,
    pub mime_type: Option<String>,
    pub created_at: i64,
    pub created_by: String,
    pub size_bytes: i64,
}

/// The keyset position [`crate::VaultStore::list`] resumes after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultCursor {
    pub created_at: i64,
    pub content_hash: String,
}

/// One page of [`crate::VaultStore::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultPage {
    pub rows: Vec<VaultListRow>,
    pub has_more: bool,
}

/// The row returned by [`crate::VaultStore::get`].
pub struct VaultRecord {
    pub content_hash: String,
    pub content: Vec<u8>,
    pub mime_type: Option<String>,
    pub source_ref: String,
    pub created_at: i64,
    pub created_by: String,
}

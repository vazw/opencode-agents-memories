//! Scope probes for the purge erasure leg (ADR-0012 D-13, D-15).
//!
//! These are the only path questions the leg asks before it may erase a
//! scope: is the name a valid scope hash, does the scope have a database, does
//! it have key material, and which scopes exist under `{root}/vault/`?
//!
//! # Directory names only
//!
//! [`enumerate_scopes`] reads directory names and stats `vault.db`; it never
//! opens a database. Opening an unaddressed scope would read its key and could
//! fail the whole purge for a scope the request never named (D-15 rejected
//! scanning them), so a scope with a missing key must not be touched here.
//! Every builder validates the name through the crate's `key` module, so no
//! probe can join an unvalidated string onto the root.

use std::path::Path;

use crate::VaultError;
use crate::schema::{VAULT_DB_NAME, VAULT_DIR};

/// Whether `scope` is exactly 16 lowercase hex characters (ADR-0012 D-2).
///
/// Delegates the one validator the crate already consumes; this module adds no
/// second grammar.
pub fn is_valid_scope(scope: &str) -> bool {
    mem_core::scope::is_valid_scope_hash(scope)
}

/// Whether the scope holds a database (`{root}/vault/{scope}/vault.db`).
///
/// A present database is the leg's "this scope exists" test; an absent one is
/// `SkippedNoDatabase`, never a reason to create it.
pub fn scope_present(storage_root: &Path, scope: &str) -> Result<bool, VaultError> {
    Ok(crate::key::db_path_for(storage_root, scope)?.is_file())
}

/// Whether the scope holds key material
/// (`{root}/vault-keys/{scope}.key`).
///
/// A scope whose database exists but whose key file is gone is unrecoverable
/// (ADR-0012 D-10); the purge refuses it before any lock or delete rather than
/// opening it and failing half way.
pub fn scope_key_present(storage_root: &Path, scope: &str) -> Result<bool, VaultError> {
    Ok(crate::key::key_path_for(storage_root, scope)?.is_file())
}

/// Every scope under `{root}/vault/` that holds a `vault.db`, sorted.
///
/// Invalid directory names (anything that is not 16 lowercase hex) and
/// directories without a database are skipped. An absent `vault/` directory
/// answers an empty list, not an error: a root with no vault tier has nothing
/// to enumerate.
pub fn enumerate_scopes(storage_root: &Path) -> Result<Vec<String>, VaultError> {
    let vault_dir = storage_root.join(VAULT_DIR);
    let entries = match std::fs::read_dir(&vault_dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(VaultError::Io {
                path: vault_dir,
                source,
            });
        }
    };
    let mut scopes = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| VaultError::Io {
            path: vault_dir.clone(),
            source,
        })?;
        // A non-UTF-8 name cannot be a valid scope hash; skip, never fail.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !is_valid_scope(&name) {
            continue;
        }
        if entry.path().join(VAULT_DB_NAME).is_file() {
            scopes.push(name);
        }
    }
    scopes.sort();
    Ok(scopes)
}

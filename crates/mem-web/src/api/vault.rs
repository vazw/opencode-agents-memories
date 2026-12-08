//! `GET /api/vault` and `GET /api/vault/{id}` — the W8d read-only vault
//! surface.
//!
//! Both routes are scoped by container tag exactly like every other scoped
//! endpoint: the tag resolves through [`super::guard`] **before** the port is
//! reached, and a rejection never echoes the tag (D-10). The vault's own
//! 16-hex scope hash is what the port receives — never the container tag, and
//! never a path.
//!
//! The list carries metadata only; the detail carries the base64 payload. An
//! encryption-off configuration answers the fixed `503`, a payload past the
//! display cap the fixed `413`, and a well-formed miss the fixed `404`.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;

use super::dto::VaultCursorDto;
use super::envelope;
use super::guard::{INVALID_CONTAINER_TAG, resolve_scoped_request};
use super::ports::{VAULT_LIST_LIMIT_DEFAULT, VAULT_LIST_LIMIT_MAX};
use super::{parse_positive, port_failure, query_first};
use crate::server::AppState;

/// The fixed `400` of a vault id that is not 64 lowercase hex.
pub const INVALID_VAULT_ID: &str = "Invalid verbatim entry id";

/// The fixed `400` of a cursor that is half-present or malformed.
pub const INVALID_VAULT_CURSOR: &str = "Invalid verbatim cursor";

/// The fixed `404` of a well-formed id the vault does not hold.
pub const VAULT_ENTRY_NOT_FOUND: &str = "Verbatim entry not found";

/// The vault's entry id shape: 64 lowercase hex (the store's id, wire form).
fn is_64_lower_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `GET /api/vault?tag=` — one metadata page, newest first.
pub async fn list_vault_entries(
    State(state): State<Arc<AppState>>,
    Query(query): super::QueryPairs,
) -> Response {
    let scoped = match scoped_from_query(&query) {
        Ok(scoped) => scoped,
        Err(response) => return response,
    };
    let limit = match parse_positive(query_first(&query, "limit"), VAULT_LIST_LIMIT_DEFAULT) {
        Ok(limit) => limit.min(VAULT_LIST_LIMIT_MAX),
        Err(response) => return response,
    };
    let cursor = match vault_cursor(&query) {
        Ok(cursor) => cursor,
        Err(response) => return response,
    };
    match state.api.vault.list(&scoped, limit, cursor).await {
        Ok(page) => envelope::ok(&page),
        Err(error) => port_failure("GET /api/verbatim", error),
    }
}

/// `GET /api/vault/{id}?tag=` — one entry's metadata plus its base64 payload.
pub async fn get_vault_entry(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): super::QueryPairs,
) -> Response {
    let scoped = match scoped_from_query(&query) {
        Ok(scoped) => scoped,
        Err(response) => return response,
    };
    if !is_64_lower_hex(&id) {
        return envelope::bad_request(INVALID_VAULT_ID);
    }
    match state.api.vault.open(&scoped, &id).await {
        Ok(Some(detail)) => envelope::ok(&detail),
        Ok(None) => envelope::json(
            StatusCode::NOT_FOUND,
            envelope::error(VAULT_ENTRY_NOT_FOUND),
        ),
        Err(error) => port_failure("GET /api/verbatim/{id}", error),
    }
}

/// Resolves the mandatory `?tag=` to the vault's 16-hex scope hash.
fn scoped_from_query(query: &[(String, String)]) -> Result<String, Response> {
    let Some(tag) = query_first(query, "tag") else {
        return Err(envelope::bad_request(INVALID_CONTAINER_TAG));
    };
    resolve_scoped_request(tag)
        .map(|scoped| scoped.hash)
        .map_err(|_| envelope::bad_request(INVALID_CONTAINER_TAG))
}

/// Parses the cursor pair: both keys or neither, and the hash must be the
/// vault's 64-lowercase-hex id shape.
fn vault_cursor(query: &[(String, String)]) -> Result<Option<VaultCursorDto>, Response> {
    match (
        query_first(query, "beforeCreatedAt"),
        query_first(query, "beforeHash"),
    ) {
        (None, None) => Ok(None),
        (Some(created_at), Some(hash)) if is_64_lower_hex(hash) => {
            let created_at = created_at
                .parse::<i64>()
                .map_err(|_| envelope::bad_request(INVALID_VAULT_CURSOR))?;
            Ok(Some(VaultCursorDto {
                created_at,
                hash: hash.to_string(),
            }))
        }
        _ => Err(envelope::bad_request(INVALID_VAULT_CURSOR)),
    }
}

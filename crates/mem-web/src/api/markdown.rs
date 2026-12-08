//! `GET /api/markdown/status` and `POST /api/markdown/reindex` — the markdown
//! backend's two routes (upstream `web-server.ts:608,613`).
//!
//! Both resolve the mandatory `?tag=` through [`resolve_scoped_request`]
//! **before** the port is reached: a rejection is the fixed `400` and the tag
//! is never echoed (D-10). The handler then forwards the request's tag itself,
//! because the folder's rows are matched by `metadata.markdownRelPath` under
//! exactly that container.
//!
//! **Report-only is a success, not an error:** a `POST` with no `confirm`
//! answers `200 {"success":true,"data":{…}}` with `deleted: 0`, the full
//! `missingOnDisk` list and a non-null `confirmation`. That is the only way a
//! client obtains a token. A mismatched token and a held reconcile are `409`
//! with fixed bodies; a disabled backend is the `200` business error; only the
//! no-deps degrade answers the documented `501`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::response::Response;

use mem_portability::markdown::MarkdownError;

use super::envelope;
use super::guard::{INVALID_CONTAINER_TAG, resolve_scoped_request};
use super::ports::{MARKDOWN_NOT_ENABLED, MarkdownPortError, PortError};
use super::{QueryPairs, json_body_or_default, port_failure, query_first};
use crate::server::AppState;

/// `POST /api/markdown/reindex` body. No `confirm` is the report-only pass.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct ReindexRequest {
    /// The token a previous report handed the client.
    confirm: Option<String>,
}

/// `GET /api/markdown/status` — the backend's read-only snapshot. A
/// composed-but-disabled backend answers `enabled: false`, never the `404`.
pub async fn markdown_status(
    State(state): State<Arc<AppState>>,
    Query(query): QueryPairs,
) -> Response {
    let tag = match scoped_tag(&query) {
        Ok(tag) => tag,
        Err(response) => return response,
    };
    match state.api.markdown.status(&tag).await {
        Ok(status) => envelope::ok(&status),
        Err(error) => markdown_failure("GET /api/markdown/status", error),
    }
}

/// `POST /api/markdown/reindex` — one reconcile pass. Report-only without a
/// `confirm`; deletes only on an exact match.
pub async fn markdown_reindex(
    State(state): State<Arc<AppState>>,
    Query(query): QueryPairs,
    body: Bytes,
) -> Response {
    let tag = match scoped_tag(&query) {
        Ok(tag) => tag,
        Err(response) => return response,
    };
    let request: ReindexRequest = json_body_or_default(&body);
    let confirm = request.confirm.filter(|value| !value.is_empty());

    match state.api.markdown.reindex(&tag, confirm.as_deref()).await {
        Ok(report) => envelope::ok(&report),
        Err(error) => markdown_failure("POST /api/markdown/reindex", error),
    }
}

/// Maps the reconciler's failures onto the port's carriers: a disabled backend
/// and a mismatch/a held pass are business answers, everything else is the
/// D-9 `500` (the detail goes to the log, never the wire).
fn markdown_failure(endpoint: &'static str, error: MarkdownPortError) -> Response {
    match error {
        MarkdownPortError::Unavailable => port_failure(endpoint, PortError::Unavailable),
        MarkdownPortError::Markdown(MarkdownError::NotEnabled) => {
            envelope::business_error(MARKDOWN_NOT_ENABLED)
        }
        MarkdownPortError::Markdown(MarkdownError::ConfirmationMismatch) => {
            port_failure(endpoint, PortError::ConfirmationMismatch)
        }
        MarkdownPortError::Markdown(MarkdownError::Busy) => {
            port_failure(endpoint, PortError::BusyMarkdown)
        }
        MarkdownPortError::Markdown(other) => {
            port_failure(endpoint, PortError::Store(other.to_string()))
        }
    }
}

/// Resolves the mandatory `?tag=` through the traversal guard, returning the
/// request's own tag for the port (the guard validates, it never rewrites).
fn scoped_tag(query: &[(String, String)]) -> Result<String, Response> {
    let Some(tag) = query_first(query, "tag") else {
        return Err(envelope::bad_request(INVALID_CONTAINER_TAG));
    };
    resolve_scoped_request(tag).map_err(|_| envelope::bad_request(INVALID_CONTAINER_TAG))?;
    Ok(tag.to_string())
}

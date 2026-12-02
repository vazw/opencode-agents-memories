//! `GET /api/graph?tag=...` — Memory Explorer Graph bucket projection.
//!
//! Project-scope only. The tag is validated before any port call and never
//! echoed. Missing registered shards fail closed with 503 and no partial totals.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use mem_core::scope::Scope;

use super::dto::{GraphBucketDto, GraphLeafDto, GraphResponseDto};
use super::envelope;
use super::guard::{INVALID_CONTAINER_TAG, resolve_scoped_request};
use super::{port_failure, query_values};
use crate::server::AppState;

/// `GET /api/graph?tag=...`
pub async fn get_graph(
    State(state): State<Arc<AppState>>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let tags = query_values(&query, "tag");
    if tags.len() != 1 {
        return envelope::bad_request(INVALID_CONTAINER_TAG);
    }
    let tag = tags[0].trim();
    if tag.is_empty() {
        return envelope::bad_request(INVALID_CONTAINER_TAG);
    }
    let scoped = match resolve_scoped_request(tag) {
        Ok(scoped) => scoped,
        Err(_) => return envelope::bad_request(INVALID_CONTAINER_TAG),
    };
    if scoped.scope != Scope::Project {
        return envelope::bad_request(INVALID_CONTAINER_TAG);
    }

    let shards = match state
        .api
        .memory
        .shards(Some(Scope::Project), Some(&scoped.hash))
        .await
    {
        Ok(shards) => shards,
        Err(error) => return port_failure("GET /api/graph", error),
    };
    if let Err(error) = state.api.memory.verify_shards(&shards).await {
        return port_failure("GET /api/graph", error);
    }

    let mut totals = [0u64; 3];
    let mut leaves: [Vec<GraphLeafDto>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for shard in &shards {
        let projection = match state.api.memory.graph_bucket_projection(shard, tag).await {
            Ok(projection) => projection,
            Err(error) => return port_failure("GET /api/graph", error),
        };
        for bucket in 0..3 {
            totals[bucket] = totals[bucket].saturating_add(projection.totals[bucket]);
            leaves[bucket].extend(projection.leaves[bucket].iter().map(|leaf| GraphLeafDto {
                id: leaf.id.clone(),
                shard_index: shard.shard_index,
                created_at: leaf.created_at,
                label: leaf.label.clone(),
            }));
        }
    }

    for bucket in &mut leaves {
        bucket.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.shard_index.cmp(&b.shard_index))
        });
        bucket.truncate(10);
    }

    let [facts_leaves, decisions_leaves, other_leaves] = leaves;
    envelope::ok(&GraphResponseDto {
        facts: GraphBucketDto {
            total: totals[0],
            leaves: facts_leaves,
        },
        decisions: GraphBucketDto {
            total: totals[1],
            leaves: decisions_leaves,
        },
        other: GraphBucketDto {
            total: totals[2],
            leaves: other_leaves,
        },
    })
}

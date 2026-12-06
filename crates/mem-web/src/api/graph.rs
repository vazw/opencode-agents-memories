//! `GET /api/graph` — the whole-store force-directed graph.
//!
//! One payload is built per store version and cached: node tuples, project and
//! type index spaces, kNN edges and per-tag chain edges. Nothing is projected
//! per bucket, nothing is paged. The cache is keyed on the shard fingerprints
//! (row count, `MAX(updated_at)` and the pinned-row sum), so a write — a pin
//! included, which never moves `updated_at` — invalidates it without an
//! explicit signal.
//!
//! Single-flight: the tokio mutex is held across the snapshot read and the
//! compute, so two cold requests compute once.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;

use super::dto::{GraphMapDto, GraphNodeDto, GraphProjectDto, split_tags};
use super::envelope;
use super::graph_knn::{K, knn_edges};
use super::graph_layout::{layout, seeds};
use super::port_failure;
use super::ports::GraphNodeRow;
use crate::server::AppState;

/// The layout rules baked into the cached payload (bump to invalidate).
const LAYOUT_RULE_VERSION: u32 = 1;
/// The tag-edge rules baked into the cached payload (bump to invalidate).
const TAG_RULE_VERSION: u32 = 1;
/// The Barnes–Hut iteration count (the Step 0 prototype's budget).
const LAYOUT_ITERATIONS: u32 = 100;
/// The excerpt length in `char`s (the only content slice on the wire).
const EXCERPT_CHARS: usize = 96;

/// The cached graph payload keyed on the store version.
#[derive(Default)]
pub struct GraphCache {
    entry: tokio::sync::Mutex<Option<Cached>>,
}

struct Cached {
    version: String,
    body: Vec<u8>,
}

/// `GET /api/graph` — the whole-store map.
pub async fn get_graph(State(state): State<Arc<AppState>>) -> Response {
    let shards = match state.api.memory.shards(None, None).await {
        Ok(shards) => shards,
        Err(error) => return port_failure("GET /api/graph", error),
    };
    if let Err(error) = state.api.memory.verify_shards(&shards).await {
        return port_failure("GET /api/graph", error);
    }

    let mut fingerprints = Vec::with_capacity(shards.len());
    for shard in &shards {
        match state.api.memory.graph_fingerprint(shard).await {
            Ok(fingerprint) => fingerprints.push(fingerprint),
            Err(error) => return port_failure("GET /api/graph", error),
        }
    }
    let version = version_for(&fingerprints);

    let mut cache = state.graph_cache.entry.lock().await;
    if let Some(cached) = cache.as_ref()
        && cached.version == version
    {
        return respond(&cached.body);
    }

    let mut rows: Vec<(u32, GraphNodeRow)> = Vec::new();
    for shard in &shards {
        match state.api.memory.graph_snapshot(shard).await {
            Ok(mut snapshot) => {
                rows.extend(snapshot.drain(..).map(|row| (shard.shard_index, row)));
            }
            Err(error) => return port_failure("GET /api/graph", error),
        }
    }

    let version_for_body = version.clone();
    let built = tokio::task::spawn_blocking(move || build_body(rows, &version_for_body)).await;
    let body = match built {
        Ok(Some(body)) => body,
        Ok(None) => return envelope::internal_error(),
        Err(_) => return envelope::internal_error(),
    };
    *cache = Some(Cached {
        version,
        body: body.clone(),
    });
    respond(&body)
}

/// A `200` answer from the pre-serialised envelope bytes.
fn respond(body: &[u8]) -> Response {
    crate::http::response(
        StatusCode::OK,
        crate::http::JSON,
        &[],
        Body::from(body.to_vec()),
    )
}

/// The 12-lowercase-hex store version over the shard fingerprints (in
/// `shards()` order), `K`, and the layout/tag rule constants.
fn version_for(fingerprints: &[(u64, i64, u64)]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (count, max_updated_at, pinned) in fingerprints {
        eat(&count.to_le_bytes());
        eat(&max_updated_at.to_le_bytes());
        eat(&pinned.to_le_bytes());
    }
    eat(&(K as u64).to_le_bytes());
    eat(&u64::from(LAYOUT_RULE_VERSION).to_le_bytes());
    eat(&u64::from(TAG_RULE_VERSION).to_le_bytes());
    format!("{:012x}", hash & 0x0000_FFFF_FFFF_FFFF)
}

/// Builds the serialised envelope body from the raw snapshots.
///
/// `None` only when the DTO cannot be serialised (the caller answers 500).
fn build_body(mut rows: Vec<(u32, GraphNodeRow)>, version: &str) -> Option<Vec<u8>> {
    // Canonical order: by id, then the lowest shard_index first, so the
    // dedupe below keeps the lowest-index copy whatever order shards()
    // returned.
    rows.sort_by(|a, b| a.1.id.cmp(&b.1.id).then_with(|| a.0.cmp(&b.0)));
    rows.dedup_by(|a, b| a.1.id == b.1.id);
    let nodes: Vec<GraphNodeRow> = rows.into_iter().map(|(_, row)| row).collect();

    let vectors: Vec<Vec<f32>> = nodes.iter().map(|node| node.vector.clone()).collect();
    let edges = knn_edges(&vectors, K).edges;

    let mut degree = vec![0u32; nodes.len()];
    for pair in edges.chunks(2).filter(|pair| pair.len() == 2) {
        degree[pair[0] as usize] = degree[pair[0] as usize].saturating_add(1);
        degree[pair[1] as usize] = degree[pair[1] as usize].saturating_add(1);
    }

    let (projects, project_indexes) = project_space(&nodes);
    let (types, type_indexes) = type_space(&nodes);

    let positions = layout(nodes.len(), &edges, &seeds(nodes.len()), LAYOUT_ITERATIONS);
    let tuples: Vec<GraphNodeDto> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            (
                node.id.clone(),
                positions.xs[index],
                positions.ys[index],
                project_indexes[&node.container_tag],
                type_indexes[&node.memory_type.clone().unwrap_or_default()],
                u8::from(node.is_pinned),
                degree[index],
                excerpt(&node.content),
            )
        })
        .collect();

    let dto = GraphMapDto {
        version: version.to_string(),
        nodes: tuples,
        projects,
        types,
        edges,
        tag_edges: tag_edges(&nodes),
    };
    envelope::success_with_flag(true, &dto).map(String::into_bytes)
}

/// The sorted project index space and each tag's index.
fn project_space(nodes: &[GraphNodeRow]) -> (Vec<GraphProjectDto>, HashMap<String, u32>) {
    let mut tags: Vec<String> = nodes
        .iter()
        .map(|node| node.container_tag.clone())
        .collect();
    tags.sort();
    tags.dedup();
    let mut index = HashMap::with_capacity(tags.len());
    let projects = tags
        .into_iter()
        .enumerate()
        .map(|(position, tag)| {
            let label = if tag.is_empty() {
                "(no project)".to_string()
            } else {
                nodes
                    .iter()
                    .find(|node| node.container_tag == tag)
                    .and_then(|node| node.project_name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| tag.clone())
            };
            let count = nodes
                .iter()
                .filter(|node| node.container_tag == tag)
                .count() as u64;
            index.insert(tag.clone(), position as u32);
            GraphProjectDto { tag, label, count }
        })
        .collect();
    (projects, index)
}

/// The sorted type index space and each type's index.
fn type_space(nodes: &[GraphNodeRow]) -> (Vec<String>, HashMap<String, u32>) {
    let mut types: Vec<String> = nodes
        .iter()
        .map(|node| node.memory_type.clone().unwrap_or_default())
        .collect();
    types.sort();
    types.dedup();
    let index = types
        .iter()
        .enumerate()
        .map(|(position, kind)| (kind.clone(), position as u32))
        .collect();
    (types, index)
}

/// Per tag, the members in node-id order, chained by consecutive pairs.
fn tag_edges(nodes: &[GraphNodeRow]) -> Vec<u32> {
    let mut by_tag: HashMap<String, Vec<u32>> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        for tag in split_tags(node.tags.as_deref()) {
            if !tag.is_empty() {
                by_tag.entry(tag).or_default().push(index as u32);
            }
        }
    }
    let mut tags: Vec<&String> = by_tag.keys().collect();
    tags.sort();
    let mut edges = Vec::new();
    for tag in tags {
        let members = &by_tag[tag];
        for pair in members.windows(2) {
            if pair[0] != pair[1] {
                edges.push(pair[0]);
                edges.push(pair[1]);
            }
        }
    }
    edges
}

/// The first 96 `char`s of `content` (char-boundary safe).
fn excerpt(content: &str) -> String {
    content.chars().take(EXCERPT_CHARS).collect()
}

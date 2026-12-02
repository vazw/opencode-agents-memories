//! Vector subset — the WRITE + aggregation half landed in W1.2 (step 7);
//! the SEARCH half (exact scans, hybrid rank, session lookup, pins) lands
//! in W1.3 (step 3). Both halves port upstream `vector-search.ts`.
//!
//! `search_across_shards` is OUT OF SCOPE this wave (no upstream test in
//! the 8 mapped files; the API/tools wave owns it) — note, no stub.
//!
//! Column/param order mirrors upstream `insertArgs` exactly (17 params).
//! Divergence: upstream `insertVector` calls `prepareShardDb` first; here
//! schema preparation lives with the shard manager (step 8 wiring), so
//! `insert_vector` only inserts — and `search_in_shard` takes the `Db`
//! seam instead of `(shard: ShardInfo)` and never prepares either
//! (recorded). `vector32(?)` text params are the same JSON strings
//! upstream feeds (`vectorToJson` + serde_json, with NaN/Infinity mapping
//! to `null` like `JSON.stringify`).

use crate::db::{BatchMode, Db, DbHandle, Row, Statement, Value};
use crate::error::StoreError;
use crate::vector_utils::{
    distance_to_similarity, escape_like_pattern, parse_session_id_from_metadata,
    tokenize_query_text,
};

/// Upstream `MemoryRecord` write-shape (vector-search insert path only).
#[derive(Debug, Clone)]
pub struct MemoryInsert {
    pub id: String,
    pub content: String,
    pub vector: Vec<f32>,
    pub tags_vector: Option<Vec<f32>>,
    pub container_tag: String,
    pub tags: Option<String>,
    pub memory_type: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub metadata: Option<String>,
    pub session_id: Option<String>,
    pub display_name: Option<String>,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
    pub git_repo_url: Option<String>,
    pub source_prompt_created_at: Option<i64>,
}

/// Local insert statement with retention stamp for memories carrying a tags vector (issue 39 option a).
pub const INSERT_WITH_STAMP_TAGS: &str = r#"
  INSERT INTO memories (
    id, content, vector, tags_vector, container_tag, tags, type, created_at, updated_at,
    metadata, session_id, display_name, user_name, user_email, project_path, project_name, git_repo_url,
    source_prompt_created_at
  ) VALUES (?, ?, vector32(?), vector32(?), ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
"#;

/// Local insert statement with retention stamp for memories without a tags vector (issue 39 option a).
pub const INSERT_WITH_STAMP_WITHOUT_TAGS: &str = r#"
  INSERT INTO memories (
    id, content, vector, tags_vector, container_tag, tags, type, created_at, updated_at,
    metadata, session_id, display_name, user_name, user_email, project_path, project_name, git_repo_url,
    source_prompt_created_at
  ) VALUES (?, ?, vector32(?), NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
"#;

/// Upstream `vectorToJson` (serde_json maps non-finite floats to `null`,
/// matching `JSON.stringify`).
pub fn vector_to_text(vector: &[f32]) -> Result<String, StoreError> {
    // vector serialization: the failure is real and typed, 13 call sites thread it (ADR-0013 D-3)
    Ok(serde_json::to_string(vector)?)
}

/// Raw F32 little-endian vector blob — the binding shape `vector_distance_cos`
/// reads without re-parsing per row. The legacy test fixtures and
/// [`crate::vector_utils::blob_to_float32_array`] share exactly this layout
/// (no header), so the round trip is the store's own decoder.
pub fn vector_to_blob(vector: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Upstream `resolveSessionId`: explicit non-empty wins, else metadata.
/// `parseSessionIdFromMetadata` moved to `vector_utils` (single home).
pub fn resolve_session_id(session_id: Option<String>, metadata: Option<&str>) -> Option<String> {
    if let Some(id) = session_id.filter(|id| !id.is_empty()) {
        return Some(id);
    }
    parse_session_id_from_metadata(metadata)
}

/// Upstream `insertArgs` — param order pinned to the frozen INSERTs.
fn insert_args(value: &MemoryInsert) -> Result<Vec<Value>, StoreError> {
    // the parameter list carries serialized vectors, so the whole list becomes fallible with them (ADR-0013 D-3)
    let content_vector = vector_to_text(&value.vector)?;
    let mut params = vec![
        Value::Text(value.id.clone()),
        Value::Text(value.content.clone()),
        Value::Text(content_vector),
    ];
    if let Some(tags_vector) = &value.tags_vector {
        params.push(Value::Text(vector_to_text(tags_vector)?));
    }
    params.extend([
        Value::Text(value.container_tag.clone()),
        value.tags.clone().map(Value::Text).unwrap_or(Value::Null),
        value
            .memory_type
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        Value::Integer(value.created_at),
        Value::Integer(value.updated_at),
        value
            .metadata
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        resolve_session_id(value.session_id.clone(), value.metadata.as_deref())
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .display_name
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .user_name
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .user_email
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .project_path
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .project_name
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .git_repo_url
            .clone()
            .map(Value::Text)
            .unwrap_or(Value::Null),
        value
            .source_prompt_created_at
            .map(Value::Integer)
            .unwrap_or(Value::Null),
    ]);
    Ok(params)
}

/// Upstream `insertVector` statement form — the frozen INSERT chosen by
/// `tags_vector.is_some()` plus the frozen `insert_args` params. Consumed by
/// `insert_vector` and the migration/re-embed batch write paths.
/// Since issue 39, uses local constants with `source_prompt_created_at`.
pub fn insert_vector_statement(value: &MemoryInsert) -> Result<Statement, StoreError> {
    // the frozen INSERT needs the serialized params, so building it is fallible (ADR-0013 D-3)
    let params = insert_args(value)?;
    if value.tags_vector.is_some() {
        Ok(Statement::new(INSERT_WITH_STAMP_TAGS, params))
    } else {
        Ok(Statement::new(INSERT_WITH_STAMP_WITHOUT_TAGS, params))
    }
}

/// Upstream `insertVector` (no `prepareShardDb` — manager wiring, step 8).
pub async fn insert_vector(db: &dyn Db, value: &MemoryInsert) -> Result<(), StoreError> {
    let statement = insert_vector_statement(value)?;
    db.execute(&statement.sql, statement.params).await?;
    Ok(())
}

/// Upstream `countAllVectors`.
pub async fn count_all_vectors(db: &dyn Db) -> u64 {
    crate::db::query_one(db, crate::sql::COUNT_ALL_VECTORS, Vec::new())
        .await
        .ok()
        .flatten()
        .and_then(|row| row.i64("count"))
        .unwrap_or(0) as u64
}

/// Upstream `countVectors` (per container tag).
pub async fn count_vectors_by_container_tag(db: &dyn Db, container_tag: &str) -> u64 {
    crate::db::query_one(
        db,
        crate::sql::COUNT_VECTORS_BY_CONTAINER_TAG,
        vec![Value::Text(container_tag.to_string())],
    )
    .await
    .ok()
    .flatten()
    .and_then(|row| row.i64("count"))
    .unwrap_or(0) as u64
}

/// Issue 165 — the honest per-shard count behind `search`'s `total`: the same
/// `COUNT(*) … WHERE container_tag = ?` predicate family the row selection
/// uses, with a store failure **propagated** instead of coerced to `Ok(0)`
/// (`count_vectors_by_container_tag` above keeps the upstream coercion for its
/// own callers, so the caller that must distinguish "zero rows" from "unread
/// shard" gets a `Result`).
pub async fn count_in_shard(db: &dyn Db, container_tag: &str) -> Result<u64, StoreError> {
    let row = crate::db::query_one(
        db,
        crate::sql::COUNT_VECTORS_BY_CONTAINER_TAG,
        vec![Value::Text(container_tag.to_string())],
    )
    .await?;
    Ok(row.and_then(|row| row.i64("count")).unwrap_or(0).max(0) as u64)
}

/// Upstream `getAllMemories` (`SELECT *`, `created_at DESC`).
///
/// A query failure is returned, never an empty list: upstream throws, and a
/// swallowed error here is indistinguishable from an empty shard.
pub async fn get_all_memories(db: &dyn Db) -> Result<Vec<Row>, StoreError> {
    db.query(crate::sql::GET_ALL_MEMORIES, Vec::new()).await
}

/// Stats Candidate A narrow projection (no ORDER BY, no content/vector).
pub async fn get_stats_memories(db: &dyn Db) -> Result<Vec<Row>, StoreError> {
    db.query(crate::sql::GET_STATS_MEMORIES, Vec::new()).await
}

/// Upstream `getDistinctTags`.
pub async fn get_distinct_tags(db: &dyn Db) -> Vec<Row> {
    db.query(crate::sql::GET_DISTINCT_TAGS, Vec::new())
        .await
        .unwrap_or_default()
}

/// Upstream `getProjectPathCounts` row shape.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectPathCount {
    pub project_path: String,
    pub count: u64,
    pub container_tag: Option<String>,
}

/// Upstream `getProjectPathCounts` (`cnt DESC, project_path ASC`, NULL/'' cut).
pub async fn get_project_path_counts(db: &dyn Db) -> Vec<ProjectPathCount> {
    db.query(crate::sql::GET_PROJECT_PATH_COUNTS, Vec::new())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| ProjectPathCount {
            project_path: row.text("project_path").unwrap_or_default(),
            count: row.i64("cnt").unwrap_or(0) as u64,
            container_tag: row.text("container_tag"),
        })
        .collect()
}

/// Upstream `updateProjectAssociation` update shape.
#[derive(Debug, Clone)]
pub struct ProjectAssociation {
    pub container_tag: String,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
    pub display_name: Option<String>,
    pub git_repo_url: Option<String>,
}

/// Upstream `updateProjectAssociation` — returns rows changed.
pub async fn update_project_association(
    db: &dyn Db,
    old_container_tag: &str,
    update: &ProjectAssociation,
) -> Result<u64, StoreError> {
    let result = db
        .execute(
            crate::sql::UPDATE_PROJECT_ASSOCIATION,
            vec![
                Value::Text(update.container_tag.clone()),
                update
                    .project_path
                    .clone()
                    .map(Value::Text)
                    .unwrap_or(Value::Null),
                update
                    .project_name
                    .clone()
                    .map(Value::Text)
                    .unwrap_or(Value::Null),
                update
                    .display_name
                    .clone()
                    .map(Value::Text)
                    .unwrap_or(Value::Null),
                update
                    .git_repo_url
                    .clone()
                    .map(Value::Text)
                    .unwrap_or(Value::Null),
                Value::Text(old_container_tag.to_string()),
            ],
        )
        .await?;
    Ok(result.changes)
}

/// Convenience adapter used by callers holding a handle.
pub async fn insert_vector_handle(db: &DbHandle, value: &MemoryInsert) -> Result<(), StoreError> {
    insert_vector(db.as_ref(), value).await
}

// ---------------------------------------------------------------------------
// W1.3 search half (blueprint step 3) — port of upstream `vector-search.ts`
// `searchInShard` (L99–208), `keywordScores` (L213–246), `exactScanKind`
// (L248–278), `getMemoriesBySessionID` (L407–424), `pinMemory`/`unpinMemory`
// (L504–510). `searchAcrossShards` is out of scope this wave (see module doc).
// ---------------------------------------------------------------------------

/// Which vector column an exact scan ranks — upstream's `columnName`
/// argument (`"vector"` / `"tags_vector"`) made type-safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorColumn {
    Content,
    Tags,
}

/// Upstream `SearchResult` — field-for-field the hydrated object
/// (`session_id` is selected but NOT mapped upstream; do not add it).
#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub id: String,
    pub memory: String,
    pub similarity: f64,
    pub created_at: i64,
    pub tags: Vec<String>,
    pub metadata: Option<serde_json::Value>,
    pub container_tag: String,
    pub display_name: Option<String>,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
    pub git_repo_url: Option<String>,
    pub is_pinned: Option<i64>,
}

/// Upstream `parseMetadata` (L14–21). Divergence (recorded): only JSON
/// objects survive — arrays are rejected (upstream's cast merely lied).
fn parse_metadata(value: Option<&Value>) -> Option<serde_json::Value> {
    let text = match value {
        Some(Value::Text(text)) if !text.is_empty() => text,
        _ => return None,
    };
    let parsed: serde_json::Value = serde_json::from_str(text).ok()?;
    parsed.is_object().then_some(parsed)
}

/// Upstream `exactScanKind` (L248–278) over the frozen `SEARCH_EXACT_*`
/// consts — never `vector_top_k`, plain `ORDER BY dist ASC LIMIT ?`.
/// Returns `(id, similarity)` rows in scan order.
pub async fn exact_scan_kind(
    db: &dyn Db,
    query_json: &str,
    k: usize,
    container_tag: &str,
    column: VectorColumn,
) -> Result<Vec<(String, f64)>, StoreError> {
    let filtered = !container_tag.is_empty();
    let sql = match (column, filtered) {
        (VectorColumn::Content, false) => crate::sql::SEARCH_EXACT_VECTOR_ALL,
        (VectorColumn::Content, true) => crate::sql::SEARCH_EXACT_VECTOR_TAGGED,
        (VectorColumn::Tags, false) => crate::sql::SEARCH_EXACT_TAGS_VECTOR_ALL,
        (VectorColumn::Tags, true) => crate::sql::SEARCH_EXACT_TAGS_VECTOR_TAGGED,
    };
    let mut params = vec![Value::Text(query_json.to_string())];
    if filtered {
        params.push(Value::Text(container_tag.to_string()));
    }
    params.push(Value::Integer(k as i64));
    let rows = db.query(sql, params).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.text("id").unwrap_or_default(),
                // WHERE <column> IS NOT NULL pins dist non-NULL; the
                // unwrap_or mirrors upstream's Number() coercion.
                distance_to_similarity(row.f64("dist").unwrap_or(0.0)),
            )
        })
        .collect())
}

/// Upstream `keywordScores` (L213–246): per token, `%{escaped}%` LIKE over
/// content/tags, each hit adds `1 / tokens.len()` on top of the id's
/// previous score. Insertion-ordered like the JS `Map` (a repeat hit
/// updates its slot in place); `Vec` + linear update mirrors it.
///
/// Issue 169: the returned scores are the upstream `LIMIT k` *provisional*
/// values — a row deeper than `k` in a token's scan misses that token's bump.
///
/// Kept for upstream parity only — **nothing in this repository calls it**.
/// Since issue 165 `search_in_shard` takes its candidates from one
/// blend-ordered statement (`blend_ordered_ids`) and scores them with
/// `keyword_bumps`, which has no `LIMIT`; the W8 bench twin
/// (`tests/search_cost_bench.rs`) mirrors that statement (`narrow_blend_ids`),
/// so this port's only remaining reference is this definition.
pub async fn keyword_scores(
    db: &dyn Db,
    query_text: Option<&str>,
    container_tag: &str,
    limit: usize,
) -> Result<Vec<(String, f64)>, StoreError> {
    let tokens = tokenize_query_text(query_text);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let filtered = !container_tag.is_empty();
    let mut scores: Vec<(String, f64)> = Vec::new();
    let bump = 1.0 / tokens.len() as f64;
    for token in &tokens {
        let pattern = format!("%{}%", escape_like_pattern(token));
        let sql = if filtered {
            crate::sql::KEYWORD_SCORES_TAGGED
        } else {
            crate::sql::KEYWORD_SCORES_ALL
        };
        let mut params = Vec::with_capacity(4);
        if filtered {
            params.push(Value::Text(container_tag.to_string()));
        }
        params.push(Value::Text(pattern.clone()));
        params.push(Value::Text(pattern));
        params.push(Value::Integer(limit as i64));
        let rows = db.query(sql, params).await?;
        for row in rows {
            let id = row.text("id").unwrap_or_default();
            match scores.iter_mut().find(|(seen, _)| *seen == id) {
                Some((_, score)) => *score += bump,
                None => scores.push((id, bump)),
            }
        }
    }
    Ok(scores)
}

/// Issue 169: exact keyword contribution for an already-decided candidate set.
///
/// One statement over the candidate ids — no `LIMIT`, no ordering, and no
/// `container_tag` predicate (see [`crate::sql::keyword_bump_sql`]) — counts
/// each token's hit per row and divides by the token count. The value is a
/// function of `(row, tokens)` only, so a candidate's blended similarity stops
/// moving with the caller's `page_size`.
///
/// An empty id slice or an empty token set answers `Ok(Vec::new())` with **no**
/// query issued: an empty `IN ()` is a syntax error, not an empty result.
pub async fn keyword_bumps(
    db: &dyn Db,
    query_text: Option<&str>,
    ids: &[String],
) -> Result<Vec<(String, f64)>, StoreError> {
    let tokens = tokenize_query_text(query_text);
    // Same placeholder ceiling the hydrate applies; ids travel as bound params.
    let ids = &ids[..ids.len().min(1000)];
    if tokens.is_empty() || ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = crate::sql::keyword_bump_sql(ids.len(), tokens.len());
    let mut params = Vec::with_capacity(tokens.len() * 2 + ids.len());
    for token in &tokens {
        let pattern = format!("%{}%", escape_like_pattern(token));
        params.push(Value::Text(pattern.clone()));
        params.push(Value::Text(pattern));
    }
    params.extend(ids.iter().map(|id| Value::Text(id.clone())));
    let rows = db.query(&sql, params).await?;
    let bump = 1.0 / tokens.len() as f64;
    Ok(rows
        .into_iter()
        .map(|row| {
            let id = row.text("id").unwrap_or_default();
            (id, row.i64("hits").unwrap_or(0) as f64 * bump)
        })
        .collect())
}

/// Split a stored tags string into its lowercased comma chunks, **keeping the
/// padding** and dropping only a chunk that is empty after trimming. Padding is
/// kept because the SQL containment needle is compared verbatim against the raw
/// haystack: `instr(',' || tags || ',', ',' || chunk || ',')` cancels per-row
/// padding only when the chunk carries it. One caller (`blend_needles`).
fn tag_chunks(tags: &str) -> Vec<String> {
    tags.split(',')
        .map(str::to_lowercase)
        .filter(|chunk| !chunk.trim().is_empty())
        .collect()
}

/// Issue 165 — per-word needles for the blend statement's boost predicate.
///
/// `words` is the tokenized query (lowercased, 0..=16); `containment[i]` holds
/// the shard's verbatim (padding kept) tag chunks whose trimmed form is a
/// substring of `words[i]`. Sorted and deduplicated so the built statement and
/// its bind list are stable.
pub struct BlendNeedles {
    pub words: Vec<String>,
    pub containment: Vec<Vec<String>>,
}

/// Issue 165 — read the shard's distinct tag strings and derive the
/// containment needles. The read carries the **same `filtered`** as the blend
/// (`AND container_tag = ?` iff the tag is non-empty): scoping the read to the
/// tag keeps one tag's chunks from boosting another tag's rows, and skipping
/// the predicate on the empty-tag `all-projects` path keeps the
/// reverse-containment disjunct from collapsing to zero there.
async fn blend_needles(
    db: &dyn Db,
    query_text: Option<&str>,
    container_tag: &str,
) -> Result<BlendNeedles, StoreError> {
    let words = tokenize_query_text(query_text);
    if words.is_empty() {
        return Ok(BlendNeedles {
            words,
            containment: Vec::new(),
        });
    }
    let filtered = !container_tag.is_empty();
    let sql = if filtered {
        format!("{} AND container_tag = ?", crate::sql::NEEDLE_SOURCE_SQL)
    } else {
        crate::sql::NEEDLE_SOURCE_SQL.to_string()
    };
    let mut params = Vec::new();
    if filtered {
        params.push(Value::Text(container_tag.to_string()));
    }
    let rows = db.query(&sql, params).await?;
    let mut chunks: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for row in rows {
        if let Some(tags) = row.text("tags") {
            chunks.extend(tag_chunks(&tags));
        }
    }
    let containment = words
        .iter()
        .map(|word| {
            chunks
                .iter()
                .filter(|chunk| word.contains(chunk.trim()))
                .cloned()
                .collect()
        })
        .collect();
    Ok(BlendNeedles { words, containment })
}

/// Issue 165 — the shard's top `limit` ids, ordered by the exact blend (SQL
/// `ORDER BY sim DESC, created_at DESC, id ASC`, the repo's single scored
/// ordering rule — see [`scored_order`]). Membership and order are decided
/// here; the served number is still computed by the Rust blend after
/// hydration.
///
/// `filtered` is derived once from `container_tag` and handed to both the
/// builder and the bind list, so the conditional clause and its placeholder
/// cannot drift.
async fn blend_ordered_ids(
    db: &dyn Db,
    query_vector: &[f32],
    query_text: Option<&str>,
    container_tag: &str,
    limit: usize,
) -> Result<Vec<String>, StoreError> {
    let needles = blend_needles(db, query_text, container_tag).await?;
    let filtered = !container_tag.is_empty();
    let terms = crate::sql::BlendTerms {
        tokens: &needles.words,
        containment: &needles.containment,
        filtered,
    };
    let sql = crate::sql::blend_ordered_sql(&terms);
    let mut params = vec![
        Value::Blob(vector_to_blob(query_vector)),
        Value::Blob(vector_to_blob(query_vector)),
    ];
    for (word, chunks) in needles.words.iter().zip(&needles.containment) {
        params.push(Value::Text(word.clone()));
        for chunk in chunks {
            params.push(Value::Text(chunk.clone()));
        }
    }
    for token in &needles.words {
        let pattern = format!("%{}%", escape_like_pattern(token));
        params.push(Value::Text(pattern.clone()));
        params.push(Value::Text(pattern));
    }
    if filtered {
        params.push(Value::Text(container_tag.to_string()));
    }
    params.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    let rows = db.query(&sql, params).await?;
    Ok(rows
        .into_iter()
        .map(|row| row.text("id").unwrap_or_default())
        .collect())
}

/// Upstream `searchInShard` (L99–208), byte-order-faithful. Divergence
/// (recorded): takes the `Db` seam and does NOT prepare the schema —
/// preparation is manager-owned since W1.2.
///
/// Issue 165: the per-channel candidate union, its `k` floor and the 1000-id
/// clamp are gone. One blend-ordered statement per shard decides the row set;
/// the unchanged keyword-bump + hydrate + Rust blend produces the served
/// number.
pub async fn search_in_shard(
    db: &dyn Db,
    query_vector: &[f32],
    container_tag: &str,
    limit: usize,
    query_text: Option<&str>,
) -> Result<Vec<SearchResult>, StoreError> {
    let ids = blend_ordered_ids(db, query_vector, query_text, container_tag, limit).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // the query vector is serialized once and threaded: a failure is typed, not a panic (ADR-0013 D-3)
    let query_json = vector_to_text(query_vector)?;
    let filtered = !container_tag.is_empty();
    let query_words = tokenize_query_text(query_text);
    let has_keyword = !query_words.is_empty();

    // Chunk the hydrate (the frozen builder clamps its placeholders to 1000):
    // a `limit` above 1000 must not silently drop the tail. `ids` is the
    // statement's full order, so concatenating chunk results and one final
    // sort preserve it.
    let mut results: Vec<SearchResult> = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(1000) {
        // Issue 169: score the decided set exactly. `k` no longer exists;
        // this statement has no `LIMIT`, so a candidate's score is a function
        // of (row, tokens) alone.
        let keyword = keyword_bumps(db, query_text, chunk).await?;
        let sql = crate::sql::hydrate_candidates_sql(chunk.len(), filtered);
        let mut params = vec![
            Value::Text(query_json.clone()),
            Value::Text(query_json.clone()),
        ];
        params.extend(chunk.iter().cloned().map(Value::Text));
        if filtered {
            params.push(Value::Text(container_tag.to_string()));
        }
        let rows = db.query(&sql, params).await?;
        results.extend(rows.into_iter().map(|row| {
            let id = row.text("id").unwrap_or_default();
            // NULL dist (keyword-only candidate) coerces like upstream's
            // `Number(null)` → 0 before the similarity transform.
            let content_sim = distance_to_similarity(row.f64("content_dist").unwrap_or(0.0));
            let tags_sim = match row.f64("tags_dist") {
                Some(dist) => distance_to_similarity(dist),
                None => 0.0,
            };
            let memory_tags_str = row.text("tags").unwrap_or_default();
            // filter(Boolean): "".split(",") → [""], and "query".contains("")
            // is always true — trim/lowercase then drop empties first.
            let memory_tags: Vec<String> = memory_tags_str
                .split(',')
                .map(|tag| tag.trim().to_lowercase())
                .filter(|tag| !tag.is_empty())
                .collect();

            let mut exact_match_boost = 0.0;
            if !query_words.is_empty() && !memory_tags.is_empty() {
                let matches = query_words
                    .iter()
                    .filter(|word| {
                        memory_tags
                            .iter()
                            .any(|tag| tag.contains(word.as_str()) || word.contains(tag.as_str()))
                    })
                    .count();
                exact_match_boost = matches as f64 / query_words.len().max(1) as f64;
            }

            let keyword_sim = keyword
                .iter()
                .find(|(scored_id, _)| *scored_id == id)
                .map(|(_, score)| *score)
                .unwrap_or(0.0);
            let final_tags_sim = tags_sim.max(exact_match_boost);
            // With query text: blend vector + keyword. Without: classic 0.6/0.4.
            let similarity = if has_keyword {
                content_sim * 0.5 + final_tags_sim * 0.3 + keyword_sim * 0.2
            } else {
                content_sim * 0.6 + final_tags_sim * 0.4
            };

            SearchResult {
                id,
                memory: row.text("content").unwrap_or_default(),
                similarity,
                created_at: row.i64("created_at").unwrap_or(0),
                tags: if memory_tags_str.is_empty() {
                    Vec::new()
                } else {
                    memory_tags_str.split(',').map(str::to_string).collect()
                },
                metadata: parse_metadata(row.get("metadata")),
                container_tag: row.text("container_tag").unwrap_or_default(),
                // Upstream truthiness: empty string collapses to undefined.
                display_name: row.text("display_name").filter(|text| !text.is_empty()),
                user_name: row.text("user_name").filter(|text| !text.is_empty()),
                user_email: row.text("user_email").filter(|text| !text.is_empty()),
                project_path: row.text("project_path").filter(|text| !text.is_empty()),
                project_name: row.text("project_name").filter(|text| !text.is_empty()),
                git_repo_url: row.text("git_repo_url").filter(|text| !text.is_empty()),
                is_pinned: row.i64("is_pinned"),
            }
        }));
    }

    // Similarity descending, then `created_at` descending, then id ascending —
    // the statement's own total order (and the repo's single scored ordering
    // rule, [`crate::vector::scored_order`]), so an exact tie is deterministic
    // instead of hydration-ordered. The handler's global sort must use the same
    // comparator or paging cannot be exact.
    results.sort_by(|a, b| {
        b.similarity
            .partial_cmp(&a.similarity)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    results.truncate(limit);
    Ok(results)
}

/// One content-scored row (issue 50, D9): the content cosine only, with the raw
/// metadata column and the `created_at` the ordering needs.
///
/// `metadata_text` is the RAW column, never a parsed value: the bridge's
/// `classify_row` must see "malformed" and "absent" as distinct states.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoredMemory {
    pub id: String,
    pub content: String,
    pub similarity: f64,
    pub created_at: i64,
    pub metadata_text: Option<String>,
}

/// The one ordering rule for scored reads (D-26-2): similarity descending, then
/// `created_at` descending, then id ascending. The domain is finite and clamped,
/// so `partial_cmp` never sees a NaN; the fallback keeps the sort total anyway.
pub fn scored_order(left: &ScoredMemory, right: &ScoredMemory) -> std::cmp::Ordering {
    right
        .similarity
        .partial_cmp(&left.similarity)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| right.created_at.cmp(&left.created_at))
        .then_with(|| left.id.cmp(&right.id))
}

/// The content-only scored read (issue 50, D-26-10): exact cosine over the
/// content vector, tags ignored, a `NULL` `content_dist` dropped (never
/// coerced), ordered by [`scored_order`] and then truncated to `limit`.
/// Candidate ids are clamped to the hydrate builder's 1000-placeholder bound,
/// so the returned count is at most `min(limit, 1000)`.
///
/// This is deliberately NOT `search_in_shard`: that hybrid renders a
/// content-identical row as `50%` and a tags-only row as `30%`, and this read
/// must report the content cosine alone.
pub async fn search_memories_by_content(
    db: &dyn Db,
    query_vector: &[f32],
    container_tag: &str,
    limit: usize,
) -> Result<Vec<ScoredMemory>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    // the query vector is serialized once and threaded: a failure is typed, not a panic (ADR-0013 D-3)
    let query_json = vector_to_text(query_vector)?;
    let k = (limit.saturating_mul(2)).max(32);
    let mut hits =
        exact_scan_kind(db, &query_json, k, container_tag, VectorColumn::Content).await?;
    // `hydrate_candidates_sql(0, ..)` would build `IN ()`; an empty id list is
    // an empty result, never a query.
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    // Placeholder-count clamp (the frozen hydrate builder caps the SQL at
    // 1000 `?`s; ids stay BOUND PARAMS — never interpolated). The scan is
    // ordered by distance, so the nearest 1000 survive — as in
    // `search_in_shard`.
    hits.truncate(1000);

    let filtered = !container_tag.is_empty();
    let sql = crate::sql::hydrate_candidates_sql(hits.len(), filtered);
    let mut params = vec![
        Value::Text(query_json.clone()),
        Value::Text(query_json.clone()),
    ];
    params.extend(hits.into_iter().map(|(id, _)| Value::Text(id)));
    if filtered {
        params.push(Value::Text(container_tag.to_string()));
    }
    let rows = db.query(&sql, params).await?;

    let mut scored: Vec<ScoredMemory> = Vec::new();
    for row in rows {
        // The DDL forbids a vectorless row, so this drop is defensive only.
        let Some(distance) = row.f64("content_dist") else {
            continue;
        };
        scored.push(ScoredMemory {
            id: row.text("id").unwrap_or_default(),
            content: row.text("content").unwrap_or_default(),
            similarity: distance_to_similarity(distance),
            created_at: row.i64("created_at").unwrap_or(0),
            metadata_text: row.text("metadata"),
        });
    }
    scored.sort_by(scored_order);
    scored.truncate(limit);
    Ok(scored)
}

/// Upstream `getMemoriesBySessionID` (L407–424): direct `session_id` match
/// OR a metadata LIKE fallback for pre-v2 rows (`prepareShardDb` skipped —
/// manager-owned, recorded). Raw rows are returned as-is (the port's shape).
pub async fn get_memories_by_session_id(
    db: &dyn Db,
    session_id: &str,
) -> Result<Vec<Row>, StoreError> {
    let rows = db
        .query(
            crate::sql::GET_MEMORIES_BY_SESSION_ID,
            vec![
                Value::Text(session_id.to_string()),
                Value::Text(format!(r#"%"sessionID":"{session_id}"%"#)),
            ],
        )
        .await?;
    Ok(rows)
}

/// Upstream `pinMemory` (L504–506).
pub async fn pin_memory(db: &dyn Db, memory_id: &str) -> Result<(), StoreError> {
    db.execute(
        crate::sql::PIN_MEMORY,
        vec![Value::Text(memory_id.to_string())],
    )
    .await?;
    Ok(())
}

/// Upstream `unpinMemory` (L508–510).
pub async fn unpin_memory(db: &dyn Db, memory_id: &str) -> Result<(), StoreError> {
    db.execute(
        crate::sql::UNPIN_MEMORY,
        vec![Value::Text(memory_id.to_string())],
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// W6.2 REST-surface primitives (vector-search.ts). Each one is a BOUND
// statement; the container tag and the id never leave the parameter list.
// ---------------------------------------------------------------------------

/// Upstream `getMemoryById` (L403–405).
pub async fn get_memory_by_id(db: &dyn Db, memory_id: &str) -> Result<Option<Row>, StoreError> {
    crate::db::query_one(
        db,
        crate::sql::GET_MEMORY_BY_ID,
        vec![Value::Text(memory_id.to_string())],
    )
    .await
}

/// Upstream `deleteVector` (L335–337). Legacy single-shard primitive: it
/// deletes at most the one row in this `Db` and does NOT sync `shard_stats`,
/// so it is not a production caller — the port deletes through
/// [`ShardManager::delete_memory_in_scope`](crate::shard_manager::ShardManager::delete_memory_in_scope),
/// which owns the scope-wide address space and the absolute count.
pub async fn delete_memory_by_id(db: &dyn Db, memory_id: &str) -> Result<(), StoreError> {
    db.execute(
        crate::sql::DELETE_MEMORY_BY_ID,
        vec![Value::Text(memory_id.to_string())],
    )
    .await?;
    Ok(())
}

/// The absolute group delete (W3): N deletes and ONE statement-measured
/// `COUNT(*)` in the SAME `BatchMode::Write` transaction, returning the value
/// read back from `shard_stats`.
///
/// `ids` empty is a read-only no-op: it returns the stored count (0 when no
/// `shard_stats` row exists) and changes nothing.
///
/// Unbounded in batch size by contract: a caller that passes more than one id
/// must chunk. The scope-wide single-id delete passes one id per shard; the
/// batch consumer, issue 39, chunks its own id sets.
pub async fn delete_memories(db: &dyn Db, ids: &[String]) -> Result<u64, StoreError> {
    if ids.is_empty() {
        return crate::shard_facts::read_stored_count(db).await;
    }
    let mut statements = Vec::with_capacity(ids.len() + 1);
    for id in ids {
        statements.push(Statement::new(
            crate::sql::DELETE_MEMORY_BY_ID,
            vec![Value::Text(id.clone())],
        ));
    }
    statements.push(crate::shard_facts::sync_count_statement());
    db.batch(statements, BatchMode::Write).await?;
    crate::shard_facts::read_stored_count(db).await
}

/// Upstream `listMemories` (L359–381): an empty tag selects every row, a
/// non-empty one the rows of exactly that container tag. Both branches order
/// `is_pinned DESC, created_at DESC` and take the limit as a bound integer.
pub async fn list_memories_by_container_tag(
    db: &dyn Db,
    container_tag: &str,
    limit: usize,
) -> Result<Vec<Row>, StoreError> {
    if container_tag.is_empty() {
        db.query(
            crate::sql::LIST_MEMORIES_ALL,
            vec![Value::Integer(limit as i64)],
        )
        .await
    } else {
        db.query(
            crate::sql::LIST_MEMORIES_BY_CONTAINER_TAG,
            vec![
                Value::Text(container_tag.to_string()),
                Value::Integer(limit as i64),
            ],
        )
        .await
    }
}

/// Upstream `updateVector` (L339–357): rewrites the content vector and either
/// writes the tags vector or clears it (`NULL`).
pub async fn update_memory_vectors(
    db: &dyn Db,
    memory_id: &str,
    content_vector: &[f32],
    tags_vector: Option<&[f32]>,
) -> Result<(), StoreError> {
    // the content vector is serialized once and threaded: a failure is typed, not a panic (ADR-0013 D-3)
    let content = vector_to_text(content_vector)?;
    match tags_vector {
        Some(tags_vector) => {
            db.execute(
                crate::sql::UPDATE_MEMORY_VECTORS,
                vec![
                    Value::Text(content),
                    Value::Text(vector_to_text(tags_vector)?),
                    Value::Text(memory_id.to_string()),
                ],
            )
            .await?;
        }
        None => {
            db.execute(
                crate::sql::UPDATE_MEMORY_VECTORS_NO_TAGS,
                vec![Value::Text(content), Value::Text(memory_id.to_string())],
            )
            .await?;
        }
    }
    Ok(())
}

/// One leaf row for the Memory Explorer Graph bucket projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphLeafRow {
    pub id: String,
    pub created_at: i64,
    pub label: String,
}

/// Per-shard graph bucket projection: totals and top leaves for
/// facts (0), decisions (1), other (2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GraphBucketProjection {
    pub totals: [u64; 3],
    pub leaves: [Vec<GraphLeafRow>; 3],
}

/// Memory Explorer Graph per-shard projection (blueprint 20261202-0609 r10).
/// One statement, decoded by `kind`: 0 = bucket total, 1 = leaf row.
pub async fn graph_bucket_projection(
    db: &dyn Db,
    container_tag: &str,
) -> Result<GraphBucketProjection, StoreError> {
    let rows = db
        .query(
            crate::sql::GRAPH_BUCKET_PROJECTION,
            vec![Value::Text(container_tag.to_string())],
        )
        .await?;

    let mut projection = GraphBucketProjection::default();
    for row in &rows {
        let bucket = row.i64("bucket").ok_or_else(|| StoreError::Internal {
            message: "graph projection: missing bucket column".to_string(),
        })?;
        let bucket_idx = usize::try_from(bucket)
            .ok()
            .filter(|b| *b <= 2)
            .ok_or_else(|| StoreError::Internal {
                message: format!("graph projection: unknown bucket {bucket}"),
            })?;

        let kind = row.i64("kind").ok_or_else(|| StoreError::Internal {
            message: "graph projection: missing kind column".to_string(),
        })?;

        match kind {
            0 => {
                let total = row.i64("total").ok_or_else(|| StoreError::Internal {
                    message: "graph projection: missing total column".to_string(),
                })?;
                let total = u64::try_from(total).map_err(|_| StoreError::Internal {
                    message: format!(
                        "graph projection: negative total {total} for bucket {bucket_idx}"
                    ),
                })?;
                projection.totals[bucket_idx] = total;
            }
            1 => {
                let id = row.text("id").ok_or_else(|| StoreError::Internal {
                    message: "graph projection: missing id column".to_string(),
                })?;
                let created_at = row.i64("created_at").ok_or_else(|| StoreError::Internal {
                    message: "graph projection: missing created_at column".to_string(),
                })?;
                let label = row.text("label").ok_or_else(|| StoreError::Internal {
                    message: "graph projection: missing label column".to_string(),
                })?;
                let label: String = label.chars().take(160).collect();
                projection.leaves[bucket_idx].push(GraphLeafRow {
                    id,
                    created_at,
                    label,
                });
            }
            other => {
                return Err(StoreError::Internal {
                    message: format!("graph projection: unknown kind {other}"),
                });
            }
        }
    }

    Ok(projection)
}

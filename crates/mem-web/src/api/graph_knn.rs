//! Exact cosine k-nearest-neighbour edges for the whole-store graph.
//!
//! Full-scan, no approximate index: the payload is computed once per store
//! version on the server (blueprint 20261203-1357, Step 3). Scores are L2
//! cosine, k per node, ties by the lower node index. The emitted threshold is
//! the **lower median** of the per-node k-th-best scores — a score the
//! distribution actually contains, so `>=` versus `>` is an observable
//! membership difference. Edges are undirected `(min, max)` pairs, deduped
//! keeping the higher score, and emitted flat and sorted.

use std::collections::HashMap;

/// The default neighbour count per node.
pub const K: usize = 6;

/// The kNN edge layer: flat `(source, target)` pairs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnnOutput {
    pub edges: Vec<u32>,
}

/// One worker's rows: `(source index, that source's top-k `(score, target)` pairs)`.
type SourceScores = Vec<(usize, Vec<(f32, u32)>)>;

/// Highest score first; ties by the lower node index.
fn by_score_desc(a: &(f32, u32), b: &(f32, u32)) -> std::cmp::Ordering {
    b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1))
}

/// Joins the per-chunk results. A panicking worker re-raises its payload, so the
/// caller (a `spawn_blocking` task) fails and answers 500 instead of caching a
/// partial edge set: `thread::scope` only re-propagates panics it joins itself.
fn collect_rows<'scope>(
    handles: Vec<std::thread::ScopedJoinHandle<'scope, SourceScores>>,
) -> SourceScores {
    let mut rows = Vec::new();
    for handle in handles {
        match handle.join() {
            Ok(mut chunk) => rows.append(&mut chunk),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    rows
}

/// The exact cosine kNN edge set for `vectors`, keeping `k` neighbours per node.
///
/// Zero-norm and non-finite vectors are excluded. A row whose length differs
/// from the first row's is skipped; survivor indices stay original.
pub fn knn_edges(vectors: &[Vec<f32>], k: usize) -> KnnOutput {
    let n = vectors.len();
    if n < 2 || k == 0 {
        return KnnOutput::default();
    }
    let dim = vectors[0].len();
    if dim == 0 {
        return KnnOutput::default();
    }

    // L2-normalise once. `None` marks a row the cosine cannot score.
    let mut units: Vec<Option<Vec<f32>>> = Vec::with_capacity(n);
    for vector in vectors {
        if vector.len() != dim {
            units.push(None);
            continue;
        }
        let mut norm_sq = 0.0f32;
        for value in vector {
            norm_sq += value * value;
        }
        let norm = norm_sq.sqrt();
        if !norm.is_finite() || norm == 0.0 || !norm_sq.is_finite() {
            units.push(None);
            continue;
        }
        units.push(Some(vector.iter().map(|value| value / norm).collect()));
    }

    let mut best_scores: Vec<f32> = Vec::with_capacity(n);
    let mut kept: Vec<Vec<(f32, u32)>> = vec![Vec::new(); n];

    // Per-source scoring is independent and every source's scores are
    // accumulated in a fixed order, so the result is byte-identical for any
    // thread count (one thread is simply the serial case). The worker count is
    // capped at 8 (blueprint Step 3): 8 workers hold the 3 s budget for the
    // 6,151-node store (measured under `taskset -c 0-7`,
    // `.tmp/progress/a2-cold-taskset8.log`), and the cap keeps the cold
    // request from parking a whole 16-vCPU host. Small inputs stay serial.
    let threads = if n < 512 {
        1
    } else {
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .min(8)
            .min(n)
    };
    let chunk = n.div_ceil(threads);
    let scored = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for start in (0..n).step_by(chunk) {
            let end = (start + chunk).min(n);
            let units = &units;
            handles.push(scope.spawn(move || {
                let mut out: SourceScores = Vec::with_capacity(end - start);
                for source in start..end {
                    let Some(source_unit) = units[source].as_ref() else {
                        continue;
                    };
                    let mut scores: Vec<(f32, u32)> = Vec::with_capacity(n.saturating_sub(1));
                    for (target, target_unit) in units.iter().enumerate() {
                        if target == source {
                            continue;
                        }
                        let Some(target_unit) = target_unit.as_ref() else {
                            continue;
                        };
                        // Eight accumulators break the add-latency chain of the
                        // reduction (Rust has no fast-math, so one `dot` serialises
                        // on the FP add) and give the compiler fixed-size chunks.
                        // The order is fixed by position, so the score does not
                        // depend on the thread split.
                        let mut acc = [0.0f32; 8];
                        let (source_chunks, source_tail) = source_unit.as_chunks::<8>();
                        let (target_chunks, target_tail) = target_unit.as_chunks::<8>();
                        for (a, b) in source_chunks.iter().zip(target_chunks) {
                            acc[0] += a[0] * b[0];
                            acc[1] += a[1] * b[1];
                            acc[2] += a[2] * b[2];
                            acc[3] += a[3] * b[3];
                            acc[4] += a[4] * b[4];
                            acc[5] += a[5] * b[5];
                            acc[6] += a[6] * b[6];
                            acc[7] += a[7] * b[7];
                        }
                        let mut dot = (acc[0] + acc[1])
                            + (acc[2] + acc[3])
                            + (acc[4] + acc[5])
                            + (acc[6] + acc[7]);
                        for (a, b) in source_tail.iter().zip(target_tail) {
                            dot += a * b;
                        }
                        if dot.is_finite() {
                            scores.push((dot, target as u32));
                        }
                    }
                    // Only the top `k` and the k-th score survive, so select
                    // instead of sorting all `n`; the kept `k` are then sorted
                    // for the canonical order the merge relies on.
                    if scores.len() > k {
                        scores.select_nth_unstable_by(k - 1, by_score_desc);
                        scores.truncate(k);
                    }
                    scores.sort_by(by_score_desc);
                    out.push((source, scores));
                }
                out
            }));
        }
        collect_rows(handles)
    });

    for (source, scores) in scored {
        if let Some(&(kth, _)) = scores.last() {
            best_scores.push(kth);
            kept[source] = scores;
        }
    }

    if best_scores.is_empty() {
        return KnnOutput::default();
    }
    best_scores.sort_by(f32::total_cmp);
    let median = best_scores[(best_scores.len() - 1) / 2];

    let mut undirected: HashMap<(u32, u32), f32> = HashMap::new();
    for (source, neighbours) in kept.iter().enumerate() {
        let source = source as u32;
        for &(score, target) in neighbours {
            if score < median {
                continue;
            }
            let pair = (source.min(target), source.max(target));
            let entry = undirected.entry(pair).or_insert(score);
            if score > *entry {
                *entry = score;
            }
        }
    }

    let mut pairs: Vec<(u32, u32)> = undirected.into_keys().collect();
    pairs.sort_unstable();
    let mut edges = Vec::with_capacity(pairs.len() * 2);
    for (source, target) in pairs {
        edges.push(source);
        edges.push(target);
    }
    KnnOutput { edges }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_a_panicking_worker_re_raises_instead_of_emitting_partial_edges() {
        let outcome = std::panic::catch_unwind(|| {
            std::thread::scope(|scope| {
                let handles = vec![scope.spawn(|| -> Vec<(usize, Vec<(f32, u32)>)> {
                    panic!("injected worker panic")
                })];
                crate::api::graph_knn::collect_rows(handles)
            })
        });
        assert!(
            outcome.is_err(),
            "a panicking worker must not be swallowed into a partial edge set"
        );
    }
}

//! Step 3 RED / GREEN: exact cosine kNN edge construction.

use mem_web::api::graph_knn::knn_edges;

fn v(values: &[f32]) -> Vec<f32> {
    values.to_vec()
}

/// The same L2 normalisation `knn_edges` uses, for the tie fixture's
/// precondition assertions.
fn unit(vector: &[f32]) -> Vec<f32> {
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    vector.iter().map(|x| x / norm).collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

#[test]
fn test_knn_cosine_beats_a_longer_off_axis_vector() {
    // Raw dot prefers node2 (10.0); cosine prefers node1 (1.0 vs 0.7071).
    let vectors = [v(&[1.0, 0.0]), v(&[0.1, 0.0]), v(&[10.0, 10.0])];
    assert_eq!(knn_edges(&vectors, 1).edges, vec![0, 1]);
}

#[test]
fn test_knn_threshold_is_inclusive_at_the_median() {
    // 10 nodes, k=1: best scores are 0.5331 (node 0) plus the nine basis
    // cosines; the pinned lower median (index 4) is 0.2962, the edge to node 5.
    let mut node0 = vec![];
    for value in (1..=9).rev() {
        node0.push(value as f32);
    }
    let mut vectors = vec![node0];
    for axis in 0..9 {
        let mut basis = vec![0.0f32; 9];
        basis[axis] = 1.0;
        vectors.push(basis);
    }
    assert_eq!(vectors.len(), 10);
    assert_eq!(
        knn_edges(&vectors, 1).edges,
        vec![0, 1, 0, 2, 0, 3, 0, 4, 0, 5]
    );
}

#[test]
fn test_knn_union_is_undirected_and_deduplicated() {
    let vectors = [v(&[1.0, 0.0]), v(&[0.8, 0.6])];
    assert_eq!(knn_edges(&vectors, 1).edges, vec![0, 1]);
}

#[test]
fn test_knn_tie_breaks_by_node_index() {
    let vectors = [
        v(&[1.0, 0.0, 0.0, 0.0, 0.0]),
        v(&[0.5, 0.5, 0.25, 0.0, 0.0]),
        v(&[0.5, 0.25, 0.5, 0.0, 0.0]),
        v(&[0.0, 0.0, 0.0, 1.0, 0.0]),
        v(&[0.0, 0.0, 0.0, 0.6, 0.8]),
    ];
    let units: Vec<Vec<f32>> = vectors.iter().map(|vector| unit(vector)).collect();
    let d01 = dot(&units[0], &units[1]);
    let d02 = dot(&units[0], &units[2]);
    let d12 = dot(&units[1], &units[2]);
    // Same multiset permuted: the two node0 scores are the identical f32.
    assert_eq!(d01.to_bits(), d02.to_bits());
    // {1,2} is the closest pair; node0 is equidistant from each.
    assert!(d12 > d01);
    assert_eq!(knn_edges(&vectors, 1).edges, vec![0, 1, 1, 2]);
}

#[test]
fn test_knn_skips_rows_whose_vector_length_differs() {
    let vectors = [v(&[1.0, 0.0, 0.0]), v(&[1.0, 0.0]), v(&[0.9, 0.1, 0.0])];
    // The short row is excluded and the ORIGINAL index 2 survives.
    assert_eq!(knn_edges(&vectors, 1).edges, vec![0, 2]);
}

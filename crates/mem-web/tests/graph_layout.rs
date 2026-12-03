//! Step 4 RED / GREEN: deterministic seeds and a pure Barnes–Hut layout.

use mem_web::api::graph_layout::{Layout, layout, seeds};

fn bits(layout: &Layout) -> Vec<u32> {
    layout
        .xs
        .iter()
        .chain(layout.ys.iter())
        .map(|value| value.to_bits())
        .collect()
}

#[test]
fn test_seeds_are_byte_identical_across_two_calls() {
    let first = seeds(6100);
    for _ in 0..9 {
        assert_eq!(first, seeds(6100));
    }
}

#[test]
fn test_layout_is_a_pure_function_of_its_arguments() {
    let n = 60;
    let edges: Vec<u32> = (0..(n as u32 - 1)).flat_map(|i| [i, i + 1]).collect();
    let start = seeds(n);

    let once = layout(n, &edges, &start, 20);
    let twice = layout(n, &edges, &start, 20);
    assert_eq!(bits(&once), bits(&twice));

    let mut shifted = start.clone();
    shifted.rotate_left(1);
    let moved = layout(n, &edges, &shifted, 20);
    assert_ne!(bits(&once), bits(&moved));
}

#[test]
fn test_layout_clamps_non_finite_seeds() {
    let injected = [(f32::NAN, 0.0), (0.0, 0.0), (1.0, 1.0)];
    let out = layout(3, &[0, 1, 1, 2], &injected, 5);
    assert!(
        out.xs
            .iter()
            .chain(out.ys.iter())
            .all(|value| value.is_finite())
    );

    let xs = serde_json::to_value(&out.xs).expect("serialise xs");
    let ys = serde_json::to_value(&out.ys).expect("serialise ys");
    for array in [xs, ys] {
        let array = array.as_array().expect("an array");
        assert!(array.iter().all(serde_json::Value::is_number));
    }
}

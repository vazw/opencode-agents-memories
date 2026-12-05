//! The pure flat graph scene: the disc map, the view, the frame and its pick.
//! Every test drives `web_ui::graph_scene` directly; no canvas pixel is read.
#![cfg(target_arch = "wasm32")]

use std::f32::consts::{PI, TAU};

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::graph::{GraphMap, Layer};
use web_ui::graph_scene::{
    BAND_MIN, BANDS, FlatMap, FlatPoint, Frame, Mark, NodeVertex, PICK_RADIUS, View, pick_frame,
    project, ring_radius, zoom_about,
};

fn close(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol
}

/// A one-project, `n`-node map with the given wire coordinates, degree 16.
fn map_with(points: &[(f32, f32)]) -> GraphMap {
    let nodes = points
        .iter()
        .enumerate()
        .map(|(index, &(x, y))| {
            (
                format!("mem-{index}"),
                x,
                y,
                0usize,
                0usize,
                0u8,
                16u32,
                String::new(),
            )
        })
        .collect();
    GraphMap {
        version: "0123456789ab".to_string(),
        nodes,
        projects: Vec::new(),
        types: Vec::new(),
        edges: Vec::new(),
        tag_edges: Vec::new(),
    }
}

/// A single-project map with a per-node project index and flat edge list.
fn map_nodes(n: usize, project: usize, edges: Vec<u32>) -> GraphMap {
    let nodes = (0..n)
        .map(|index| {
            (
                format!("mem-{index}"),
                index as f32,
                0.0f32,
                project,
                0usize,
                0u8,
                16u32,
                String::new(),
            )
        })
        .collect();
    GraphMap {
        version: "0123456789ab".to_string(),
        nodes,
        projects: Vec::new(),
        types: Vec::new(),
        edges,
        tag_edges: Vec::new(),
    }
}

/// A `rows`×`cols` lattice at the CDP fixture's world origin, `step` apart.
fn grid_map(rows: usize, cols: usize, step: f32) -> GraphMap {
    let mut points = Vec::with_capacity(rows * cols);
    for row in 0..rows {
        for col in 0..cols {
            points.push((1200.0 + step * col as f32, 1200.0 + step * row as f32));
        }
    }
    map_with(&points)
}

/// The CDP stage's box at mount, 1292×896, mount = 376.32.
fn stage_view() -> View {
    View {
        mount: 376.32,
        scale: 1.0,
        tx: 0.0,
        ty: 0.0,
        w: 1292.0,
        h: 896.0,
        dpr: 1.0,
    }
}

/// A 400×400 box, mount 120.
fn view() -> View {
    View {
        mount: 120.0,
        scale: 1.0,
        tx: 0.0,
        ty: 0.0,
        w: 400.0,
        h: 400.0,
        dpr: 1.0,
    }
}

/// The coordinate median about which `FlatMap::new` centres the disc.
fn median_of(map: &GraphMap) -> (f32, f32) {
    let n = map.nodes.len();
    let mut xs: Vec<f32> = map.nodes.iter().map(|node| node.1).collect();
    let mut ys: Vec<f32> = map.nodes.iter().map(|node| node.2).collect();
    xs.sort_by(|a, b| a.total_cmp(b));
    ys.sort_by(|a, b| a.total_cmp(b));
    (xs[n / 2], ys[n / 2])
}

/// Every node's normalised radius, recomputed from the wire coordinates.
fn radii(map: &GraphMap) -> Vec<f32> {
    let (cx, cy) = median_of(map);
    let mut rmax = 0.0f32;
    for node in &map.nodes {
        rmax = rmax.max((node.1 - cx).hypot(node.2 - cy));
    }
    map.nodes
        .iter()
        .map(|node| {
            let d = (node.1 - cx).hypot(node.2 - cy);
            if d < 1e-6 || rmax < 1e-6 {
                0.0
            } else {
                d / rmax
            }
        })
        .collect()
}

/// Each node's equal-count band, recomputed from the normalised radii.
fn bands_of(radius: &[f32]) -> Vec<usize> {
    let n = radius.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| radius[a].total_cmp(&radius[b]).then(a.cmp(&b)));
    let mut bands = vec![0usize; n];
    for (rank, &index) in order.iter().enumerate() {
        bands[index] = ((rank * BANDS) / n).min(BANDS - 1);
    }
    bands
}

#[wasm_bindgen_test]
fn test_flat_map_points_lie_within_the_unit_disc() {
    let mut points = Vec::new();
    for row in 0..64 {
        for col in 0..64 {
            points.push((col as f32, row as f32));
        }
    }
    let map = map_with(&points);
    let flat = FlatMap::new(&map);
    assert_eq!(flat.points.len(), 64 * 64);
    for (index, point) in flat.points.iter().enumerate() {
        let norm = point.u.hypot(point.v);
        assert!(
            norm <= 1.0 + 1e-4,
            "node {index} is off the unit disc: hypot {norm}; the rmax-omitted mutant puts the rim at rmax"
        );
    }
}

#[wasm_bindgen_test]
fn test_flat_projection_matches_the_hand_computed_pixels() {
    let flat = FlatMap {
        points: vec![
            FlatPoint { u: 0.0, v: 0.0 },
            FlatPoint { u: 0.5, v: 0.0 },
            FlatPoint { u: 0.0, v: -0.5 },
        ],
    };
    let view = view();
    let expect = |index: usize, x: f32, y: f32, why: &str| {
        let (sx, sy) = project(&flat, &view, index)
            .unwrap_or_else(|| panic!("{why}: missing, expected ({x}, {y})"));
        assert!(
            close(sx, x, 0.01) && close(sy, y, 0.01),
            "{why}: ({sx}, {sy}) != ({x}, {y})"
        );
    };
    expect(0, 200.0, 200.0, "the centre");
    expect(1, 260.0, 200.0, "u = 0.5 to the right");
    expect(
        2,
        200.0,
        260.0,
        "v = −0.5 is downward; the h/2 + mutant gives 140",
    );
}

#[wasm_bindgen_test]
fn test_flat_map_puts_the_median_node_at_the_stage_centre() {
    // Eight nodes on a ray plus a far outlier. Sorted x is −10,−5,−3,0,3,5,10,1000,
    // so xs[4] = 3 and ys[4] = 0: node 4 is the coordinate median and has r = 0.
    // The mean would be x = 125 and would put node 4 off the centre.
    let map = map_with(&[
        (-10.0, 0.0),
        (-5.0, 0.0),
        (-3.0, 0.0),
        (0.0, 0.0),
        (3.0, 0.0),
        (5.0, 0.0),
        (10.0, 0.0),
        (1000.0, 0.0),
    ]);
    let flat = FlatMap::new(&map);
    let (sx, sy) = project(&flat, &view(), 4).expect("the median is in the disc");
    assert!(
        close(sx, 200.0, 0.5) && close(sy, 200.0, 0.5),
        "node 4 -> ({sx}, {sy}); the mean-instead-of-median mutant moves it"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_hand_constants() {
    // A 7-node ray through the median at y = 0: rmax = 10, so r = |x| / 10 and the
    // band pass never runs (7 nodes). At scale 2.5, mount 120: node 5 (r 0.5) sits
    // at 2.5·(200 + 60) = 650, node 4 (r 0.3) at 590, node 1 (az π, r 0.5) at 350.
    let map = map_with(&[
        (-10.0, 0.0),
        (-5.0, 0.0),
        (-3.0, 0.0),
        (0.0, 0.0),
        (3.0, 0.0),
        (5.0, 0.0),
        (10.0, 0.0),
    ]);
    let flat = FlatMap::new(&map);
    let view = View {
        scale: 2.5,
        ..view()
    };
    let expect = |index: usize, sx: f32, sy: f32, why: &str| {
        let (x, y) = project(&flat, &view, index)
            .unwrap_or_else(|| panic!("{why}: missing, expected ({sx}, {sy})"));
        assert!(
            close(x, sx, 0.01) && close(y, sy, 0.01),
            "{why}: ({x}, {y}) != ({sx}, {sy})"
        );
    };
    expect(3, 500.000, 500.000, "the median is the centre");
    expect(5, 650.000, 500.000, "r = 0.5, az = 0");
    expect(4, 590.000, 500.000, "r = 0.3, az = 0");
    expect(1, 350.000, 500.000, "r = 0.5, az = π");
    expect(2, 410.000, 500.000, "r = 0.3, az = π");
    // The scale-omitted mutant yields 260.000 / 200.000 for node 5.
}

#[wasm_bindgen_test]
fn test_flat_map_bands_are_evenly_spread() {
    // 1,200 nodes = 8 bands × 150, every band at least BAND_MIN, so the pass runs
    // in all eight. Each band then holds 150 uniform angles over 144 2.5° sectors,
    // so no sector is empty; a skipped pass leaves band 7 with 82 empty sectors.
    let map = grid_map(30, 40, 1.0);
    let flat = FlatMap::new(&map);
    let radius = radii(&map);
    assert_eq!(flat.points.len(), 1200);
    let bands = bands_of(&radius);
    let mut counts = [0usize; BANDS];
    for band in &bands {
        counts[*band] += 1;
    }
    for (band, count) in counts.iter().enumerate() {
        assert!(*count >= BAND_MIN, "band {band} holds only {count} nodes");
    }
    for band in 0..BANDS {
        // The pass rewrites only rho > 0 nodes' angles meaningfully; a node at
        // the exact centre (rho = 0) paints at the centre whatever angle it was
        // assigned, so it cannot fill a wedge and is excluded. What remains must
        // span the circle with no bald wedge: the largest gap between consecutive
        // members (cyclically) stays under 3 sectors (7.5°). A skipped pass
        // leaves band 7 with a gap near 82 sectors — 200° of bare rim.
        let mut angles: Vec<f32> = (0..flat.points.len())
            .filter(|&index| bands[index] == band && radius[index] >= 1e-6)
            .map(|index| flat.points[index].v.atan2(flat.points[index].u))
            .collect();
        angles.sort_by(|a, b| a.total_cmp(b));
        let m = angles.len();
        assert!(m > 0, "band {band} has no renderable nodes");
        let mut worst = 0.0f32;
        for k in 0..m {
            let next = if k + 1 < m {
                angles[k + 1]
            } else {
                angles[0] + TAU
            };
            worst = worst.max(next - angles[k]);
        }
        assert!(
            worst <= 3.0 * TAU / 144.0,
            "band {band} leaves a {:.1}° bald wedge; the skip-pass mutant leaves whole sectors",
            worst.to_degrees()
        );
    }
}

#[wasm_bindgen_test]
fn test_flat_map_small_bands_keep_true_angles() {
    // 60 nodes: every band holds 7 or 8 nodes, below BAND_MIN, so no angle moves.
    let map = grid_map(6, 10, 60.0);
    let flat = FlatMap::new(&map);
    let radius = radii(&map);
    let bands = bands_of(&radius);
    let mut counts = [0usize; BANDS];
    for band in &bands {
        counts[*band] += 1;
    }
    for (band, count) in counts.iter().enumerate() {
        assert!(
            *count < BAND_MIN,
            "band {band} holds {count}, at or above BAND_MIN"
        );
    }
    let (cx, cy) = median_of(&map);
    for (index, point) in flat.points.iter().enumerate() {
        if radius[index] < 1e-6 {
            continue;
        }
        let expected = (map.nodes[index].2 - cy).atan2(map.nodes[index].1 - cx);
        let angle = point.v.atan2(point.u);
        // Compare modulo 2π: a node on the −x axis is −π or +π, one angle.
        let drift = (angle - expected + PI).rem_euclid(TAU) - PI;
        assert!(
            drift.abs() <= 1e-4,
            "node {index} angle {angle} != atan2 {expected}; the below-BAND_MIN pass mutant moves it"
        );
    }
}

#[wasm_bindgen_test]
fn test_flat_map_band_pass_preserves_radius() {
    // The pass rewrites angles only. On the 40×30 grid 1,199 of 1,200 nodes have
    // r < 1, so the (u, v) = (cos θ, sin θ) mutant (every node on the rim) reds
    // across the disc, not just at the boundary.
    let map = grid_map(30, 40, 1.0);
    let flat = FlatMap::new(&map);
    let radius = radii(&map);
    let mut below = 0;
    for (index, point) in flat.points.iter().enumerate() {
        let norm = point.u.hypot(point.v);
        assert!(
            close(norm, radius[index], 1e-5),
            "node {index} hypot {norm} != r {}; the rho-dropped mutant puts it at 1",
            radius[index]
        );
        if radius[index] < 1.0 {
            below += 1;
        }
    }
    assert!(
        below >= 1196,
        "only {below} nodes have r < 1; the fixture must red the rim mutant widely"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_is_deterministic() {
    let map = grid_map(6, 10, 60.0);
    let first = FlatMap::new(&map);
    let second = FlatMap::new(&map);
    assert_eq!(
        first.points, second.points,
        "two builds of one map must be byte-identical"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_is_filter_invariant() {
    // The pass-6 fixture: the 60-grid (project 0) plus 30 project-1 nodes at x
    // 1100. The extras move the median (1500 → 1320) and rmax (349.9 → 456.9), so
    // a per-filter rebuild would put node 35 back at (646, 448) — 148.24 px away.
    let mut map = grid_map(6, 10, 60.0);
    for index in 0..30 {
        map.nodes.push((
            format!("mem-far-{index}"),
            1100.0,
            1380.0,
            1usize,
            0usize,
            0u8,
            16u32,
            String::new(),
        ));
    }
    let flat = FlatMap::new(&map);
    let view = stage_view();
    let (x, y) = project(&flat, &view, 35).expect("node 35 is in the disc");
    assert!(
        close(x, 794.24, 0.05) && close(y, 448.0, 0.05),
        "node 35 -> ({x}, {y}); the whole-map median gives 794.24"
    );
    assert!(
        close(x - 646.0, 148.24, 0.05),
        "the per-filter median would move node 35 by 148.24 px, got {}",
        x - 646.0
    );

    let position = |filter: Option<usize>| {
        let mut frame = Frame::default();
        frame.build(&map, &flat, &view, filter, Layer::Knn, |_| Mark::Normal);
        frame
            .nodes
            .iter()
            .find(|node| node.index == 35)
            .map(|node| (node.x, node.y))
    };
    assert_eq!(
        position(Some(0)),
        position(None),
        "the project filter must not rebuild the map"
    );
}

#[wasm_bindgen_test]
fn test_frame_filter_gates_the_pick() {
    // Two nodes 1.2 px apart: index 0 is project 0, index 1 is project 1. A pick
    // at index 1's own pixel returns 1 unfiltered; with project 0 kept, the
    // filtered frame must return 0.
    let mut map = map_nodes(2, 0, Vec::new());
    map.nodes[1].3 = 1;
    let flat = FlatMap {
        points: vec![FlatPoint { u: 0.0, v: 0.0 }, FlatPoint { u: 0.01, v: 0.0 }],
    };
    let view = view();
    let (bx, by) = project(&flat, &view, 1).expect("node 1 is in the disc");

    let mut filtered = Frame::default();
    filtered.build(&map, &flat, &view, Some(0), Layer::Knn, |_| Mark::Normal);
    assert_eq!(
        pick_frame(&filtered, bx, by, PICK_RADIUS),
        Some(0),
        "the filtered-out node 1 must not be pickable; the pick-ignores-filter mutant returns 1"
    );

    let mut unfiltered = Frame::default();
    unfiltered.build(&map, &flat, &view, None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(
        pick_frame(&unfiltered, bx, by, PICK_RADIUS),
        Some(1),
        "without the filter the pick returns node 1"
    );
}

#[wasm_bindgen_test]
fn test_pick_returns_the_nearest_screen_node_within_the_radius() {
    let mut frame = Frame::default();
    frame.w = 400;
    frame.h = 400;
    frame.nodes.push(NodeVertex {
        x: 206.0,
        y: 200.0,
        r: 6.0,
        index: 0,
        mark: Mark::Normal,
    });
    frame.nodes.push(NodeVertex {
        x: 202.0,
        y: 200.0,
        r: 6.0,
        index: 1,
        mark: Mark::Normal,
    });
    assert_eq!(
        pick_frame(&frame, 200.0, 200.0, PICK_RADIUS),
        Some(1),
        "both are inside 8 px; the 2 px node wins over the 6 px one (the first-within mutant returns 0)"
    );
    assert_eq!(pick_frame(&frame, 0.0, 0.0, PICK_RADIUS), None);
}

#[wasm_bindgen_test]
fn test_pick_ties_go_to_the_later_entry() {
    // Two nodes on one pixel, indices 0 then 1. The draw is index-ascending, so
    // the later entry is the mark painted on top and owns the 5.89 % overplot.
    let mut frame = Frame::default();
    frame.nodes.push(NodeVertex {
        x: 200.0,
        y: 200.0,
        r: 6.0,
        index: 0,
        mark: Mark::Normal,
    });
    frame.nodes.push(NodeVertex {
        x: 200.0,
        y: 200.0,
        r: 6.0,
        index: 1,
        mark: Mark::Normal,
    });
    assert_eq!(
        pick_frame(&frame, 200.0, 200.0, PICK_RADIUS),
        Some(1),
        "the earlier-entry mutant returns 0"
    );
}

#[wasm_bindgen_test]
fn test_zoom_about_keeps_the_node_under_the_cursor() {
    let view = view();
    let cursor = (300.0, 200.0);
    // A single node whose base pixel is exactly the cursor: u = (300 − 200)/120.
    let flat = FlatMap {
        points: vec![FlatPoint {
            u: 5.0 / 6.0,
            v: 0.0,
        }],
    };
    let before = project(&flat, &view, 0).expect("the node is in the view");
    assert!(close(before.0, cursor.0, 1e-3) && close(before.1, cursor.1, 1e-3));

    let zoomed = zoom_about(view, cursor, 1.197);
    assert!(
        close(zoomed.scale, 1.197, 1e-5),
        "scale = 1.197, got {}",
        zoomed.scale
    );
    let (sx, sy) = project(&flat, &zoomed, 0).expect("the anchor stays in the view");
    let drift = (sx - cursor.0).hypot(sy - cursor.1);
    assert!(
        drift <= 0.5,
        "the anchored node drifted {drift} px; the offset-not-updated mutant moves it tens of px"
    );
}

#[wasm_bindgen_test]
fn test_zoom_about_clamps_and_keeps_the_anchor() {
    let view = view();
    let cursor = (300.0, 200.0);
    let flat = FlatMap {
        points: vec![FlatPoint {
            u: 5.0 / 6.0,
            v: 0.0,
        }],
    };
    let zoomed = zoom_about(view, cursor, 1000.0);
    assert!(
        close(zoomed.scale, 40.0, 1e-5),
        "scale clamps at 40, got {}",
        zoomed.scale
    );
    let (sx, sy) = project(&flat, &zoomed, 0).expect("the anchor stays in the view");
    assert!(
        close(sx, cursor.0, 0.5) && close(sy, cursor.1, 0.5),
        "the anchor drifted to ({sx}, {sy})"
    );
}

#[wasm_bindgen_test]
fn test_empty_payload_draws_and_picks_nothing() {
    let map = GraphMap {
        version: "0123456789ab".to_string(),
        nodes: Vec::new(),
        projects: Vec::new(),
        types: Vec::new(),
        edges: Vec::new(),
        tag_edges: Vec::new(),
    };
    let flat = FlatMap::new(&map);
    assert!(flat.points.is_empty());
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(frame.nodes.len(), 0);
    assert_eq!(frame.edges.len(), 0);
    assert_eq!(pick_frame(&frame, 200.0, 200.0, PICK_RADIUS), None);
}

#[wasm_bindgen_test]
fn test_degenerate_extent_does_not_divide_by_zero() {
    let single = FlatMap::new(&map_with(&[(5.0, 5.0)]));
    assert_eq!(single.points.len(), 1);
    assert_zero_radius(&single.points);

    let stacked = FlatMap::new(&map_with(&vec![(5.0, 5.0); 40]));
    assert_eq!(stacked.points.len(), 40);
    assert_zero_radius(&stacked.points);
}

fn assert_zero_radius(points: &[FlatPoint]) {
    for point in points {
        assert!(
            point.u.is_finite() && point.v.is_finite(),
            "non-finite point {point:?}"
        );
        assert!(
            close(point.u.hypot(point.v), 0.0, 1e-6),
            "a zero extent must map every node to rho = 0, got {point:?}"
        );
    }
}

#[wasm_bindgen_test]
fn test_frame_reuses_its_buffers_across_rebuilds() {
    let map = grid_map(6, 10, 60.0);
    let flat = FlatMap::new(&map);
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(frame.nodes.len(), 60);
    let capacity = frame.nodes.capacity();

    let small = grid_map(2, 5, 60.0);
    let small_flat = FlatMap::new(&small);
    frame.build(&small, &small_flat, &view(), None, Layer::Knn, |_| {
        Mark::Normal
    });
    assert_eq!(frame.nodes.len(), 10);
    assert_eq!(
        frame.nodes.capacity(),
        capacity,
        "the node buffer was reallocated"
    );
}

#[wasm_bindgen_test]
fn test_frame_emits_edges_between_kept_nodes() {
    // Four nodes, three edges: kept-kept, kept-filtered, filtered-kept.
    let mut map = map_nodes(4, 0, vec![0, 1, 0, 2, 2, 3]);
    map.nodes[2].3 = 1;
    let flat = FlatMap::new(&map);
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), Some(0), Layer::Knn, |_| Mark::Normal);
    assert_eq!(
        frame.edges.len(),
        1,
        "only the kept-kept edge is emitted; the filter-ignored mutant emits all three"
    );
}

#[wasm_bindgen_test]
fn test_frame_carries_dpr_and_device_size() {
    let map = map_nodes(1, 0, Vec::new());
    let flat = FlatMap::new(&map);
    let view = View {
        w: 800.0,
        h: 600.0,
        dpr: 2.0,
        mount: 240.0,
        ..view()
    };
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view, None, Layer::Knn, |_| Mark::Normal);
    assert_eq!((frame.w, frame.h), (1600, 1200));
    assert!(close(frame.dpr, 2.0, 1e-6));
    let (sx, _) = project(&flat, &view, 0).expect("centre node");
    assert!(
        close(frame.nodes[0].x, sx, 1e-4),
        "vertex x stays CSS px: {} vs {sx}",
        frame.nodes[0].x
    );
}

#[wasm_bindgen_test]
fn test_mount_for_is_two_fifths_of_the_short_side() {
    assert!(close(View::mount_for(1292.0, 896.0), 376.32, 1e-3));
    assert!(close(View::mount_for(800.0, 100.0), 42.0, 1e-3));
    assert_eq!(View::mount_for(0.0, 0.0), 0.0);
}

#[wasm_bindgen_test]
fn test_frame_marks_the_state_for_the_ring() {
    let map = map_nodes(5, 0, Vec::new());
    let flat = FlatMap::new(&map);
    let marks = [
        Mark::Normal,
        Mark::Hovered,
        Mark::Selected,
        Mark::Knn,
        Mark::Pinned,
    ];
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), None, Layer::Knn, |index| {
        marks[index as usize]
    });
    for (expected, node) in marks.iter().zip(0u32..) {
        let vertex = frame
            .nodes
            .iter()
            .find(|vertex| vertex.index == node)
            .expect("each node is emitted");
        assert_eq!(vertex.mark, *expected, "node {node} lost its mark");
    }
}

#[wasm_bindgen_test]
fn test_ring_radius_is_fill_plus_gap() {
    assert!(close(ring_radius(8.0), 8.7, 1e-5));
    assert!(close(ring_radius(6.0), 6.9, 1e-5));
}

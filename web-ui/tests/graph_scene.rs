//! The pure flat graph scene: the disc map, the view, the frame and its pick.
//! Every test drives `web_ui::graph_scene` directly; no canvas pixel is read.
#![cfg(target_arch = "wasm32")]

use std::f32::consts::{PI, TAU};

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::graph::{GraphMap, Layer};
use web_ui::graph_scene::{
    BANDS, CAP, DRAG_THRESHOLD, EdgeVertex, FlatMap, FlatPoint, Frame, Hit, HoverState, MIN_WEDGE,
    Mark, NodeVertex, PICK_RADIUS, PROFILE_R, PROJECT_R, PaintGate, R_IN, R_OUT, R_P, RootVertex,
    View, ZOOM_STEP, drag_exceeded, edge_line_width, hit_test, hover_for, hover_ring, label_for,
    pick_frame, pick_root, project, project_root, ring_radius, root_hover_text,
    suppress_for_interaction, zoom_about, zoom_button,
};

fn close(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol
}

/// A node tuple with the given wire coordinate and project index, degree 16.
fn node(index: usize, x: f32, y: f32, project: usize) -> web_ui::graph::GraphNode {
    (
        format!("mem-{index}"),
        x,
        y,
        project,
        0usize,
        0u8,
        16u32,
        String::new(),
    )
}

fn map_from(nodes: Vec<web_ui::graph::GraphNode>, edges: Vec<u32>) -> GraphMap {
    GraphMap {
        version: "0123456789ab".to_string(),
        nodes,
        projects: Vec::new(),
        types: Vec::new(),
        edges,
        tag_edges: Vec::new(),
    }
}

/// A one-project, `n`-node map with the given wire coordinates, degree 16.
fn map_with(points: &[(f32, f32)]) -> GraphMap {
    let nodes = points
        .iter()
        .enumerate()
        .map(|(index, &(x, y))| node(index, x, y, 0))
        .collect();
    map_from(nodes, Vec::new())
}

/// A single-project map with a per-node project index and flat edge list.
fn map_nodes(n: usize, project: usize, edges: Vec<u32>) -> GraphMap {
    let nodes = (0..n)
        .map(|index| node(index, index as f32, 0.0f32, project))
        .collect();
    map_from(nodes, edges)
}

/// A `rows`×`cols` lattice at the CDP fixture's world origin, `step` apart.
fn grid_map(rows: usize, cols: usize, step: f32) -> GraphMap {
    let mut nodes = Vec::with_capacity(rows * cols);
    for row in 0..rows {
        for col in 0..cols {
            nodes.push(node(
                row * cols + col,
                1200.0 + step * col as f32,
                1200.0 + step * row as f32,
                0,
            ));
        }
    }
    map_from(nodes, Vec::new())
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

/// The rank of `index` inside its own project, ordered by (distance, index).
fn rank_of(map: &GraphMap, index: usize, project: usize) -> usize {
    let (cx, cy) = median_of(map);
    let mut members: Vec<usize> = (0..map.nodes.len())
        .filter(|&i| map.nodes[i].3 == project)
        .collect();
    members.sort_by(|&a, &b| {
        let da = (map.nodes[a].1 - cx).hypot(map.nodes[a].2 - cy);
        let db = (map.nodes[b].1 - cx).hypot(map.nodes[b].2 - cy);
        da.total_cmp(&db).then(a.cmp(&b))
    });
    members.iter().position(|&i| i == index).unwrap()
}

/// The area-uniform radius law for a rank inside a project of `m` members.
fn radius_law(rank: usize, m: usize) -> f32 {
    let t = (rank as f32 + 0.5) / m as f32;
    (R_IN * R_IN + t * (R_OUT * R_OUT - R_IN * R_IN)).sqrt()
}

fn angle_in(point: FlatPoint, (a0, a1): (f32, f32)) -> bool {
    let width = a1 - a0;
    let at = point.v.atan2(point.u);
    (at - a0).rem_euclid(TAU) <= width + 1e-4
}

#[wasm_bindgen_test]
fn test_flat_map_points_lie_in_their_sector_and_the_annulus() {
    // Interleaved 6-node fixture: p0 = indices 1,3,5; p1 = 0,2,4. Median x = 10.
    // p0 distances 20,30,40 -> ranks 0,1,2; p1 distances 0,10,20 -> ranks 0,1,2.
    let projects = [1usize, 0, 1, 0, 1, 0];
    let xs = [10.0f32, -10.0, 20.0, -20.0, 30.0, -30.0];
    let nodes = (0..6).map(|i| node(i, xs[i], 0.0, projects[i])).collect();
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);

    assert_eq!(flat.sectors.len(), 2, "two projects -> two sectors");
    for (index, project) in projects.iter().enumerate() {
        let point = flat.points[index];
        let norm = point.u.hypot(point.v);
        assert!(
            (R_IN - 1e-4..=R_OUT + 1e-4).contains(&norm),
            "node {index} r {norm} is outside the annulus"
        );
        assert!(
            angle_in(point, flat.sectors[*project]),
            "node {index} angle {} is outside project {project}'s sector; the index % P mutant swaps it",
            point.v.atan2(point.u)
        );
        let rank = rank_of(&map, index, *project);
        assert!(
            close(norm, radius_law(rank, 3), 1e-3),
            "node {index} r {norm} != area law {}; the constant-r mutant reads 0.5",
            radius_law(rank, 3)
        );
    }
    // The three expected radii, in rank order.
    for (rank, expected) in [(0usize, 0.4633f32), (1, 0.7272), (2, 0.9181)] {
        assert!(
            close(radius_law(rank, 3), expected, 1e-3),
            "rank {rank} law {} != {expected}",
            radius_law(rank, 3)
        );
    }
}

#[wasm_bindgen_test]
fn test_flat_map_radius_is_the_area_uniform_rank() {
    // 40 nodes on a line x = 0..39; the median is x = 20.
    let points: Vec<(f32, f32)> = (0..40).map(|i| (i as f32, 0.0)).collect();
    let map = map_with(&points);
    let flat = FlatMap::new(&map);
    for index in 0..40 {
        let norm = flat.points[index].u.hypot(flat.points[index].v);
        assert!(
            (R_IN - 1e-4..=R_OUT + 1e-4).contains(&norm),
            "node {index} r {norm} is outside [R_IN, R_OUT]"
        );
        let rank = rank_of(&map, index, 0);
        assert!(
            close(norm, radius_law(rank, 40), 1e-5),
            "node {index} r {norm} != area law {} for rank {rank}; the raw-rho mutant puts inner nodes below R_IN",
            radius_law(rank, 40)
        );
    }
}

#[wasm_bindgen_test]
fn test_profile_root_is_the_stage_centre_and_labelled() {
    // Two projects -> roots[0] is the profile at the stage centre, roots[1..] the projects.
    let nodes = vec![node(0, 0.0, 0.0, 0), node(1, 10.0, 0.0, 1)];
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);
    assert_eq!(flat.roots.len(), 3, "profile + two project roots");

    let view = View {
        scale: 2.5,
        ..view()
    };
    let (cx, cy) = project_root(&flat, &view, 0).expect("the profile projects");
    assert!(
        close(cx, 500.0, 0.05) && close(cy, 500.0, 0.05),
        "profile root -> ({cx}, {cy}); the placed-at-R_P mutant reads (548, 500)"
    );

    let mut frame = Frame::default();
    frame.build(&map, &flat, &view, None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(
        pick_root(&frame, 500.0, 500.0, PICK_RADIUS),
        Some(0),
        "the centre picks the profile root; the roots-omitted mutant gives None"
    );

    // The label branch.
    assert_eq!(label_for(true, Some("Ada"), Some("ada")), "Ada");
    assert_eq!(label_for(true, Some(""), Some("ada")), "ada");
    assert_eq!(label_for(true, None, None), "You");
    assert_eq!(
        label_for(false, Some("Ada"), Some("ada")),
        "You",
        "the exists check must gate the names"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_project_roots_sit_on_the_ring() {
    let nodes = vec![
        node(0, 0.0, 0.0, 0),
        node(1, 10.0, 0.0, 1),
        node(2, 20.0, 0.0, 2),
        node(3, 30.0, 0.0, 3),
    ];
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);
    let p_count = flat.sectors.len();
    assert_eq!(p_count, 4, "four projects");
    let view = View {
        scale: 2.5,
        ..view()
    };
    for p in 0..p_count {
        let (x, y) = project_root(&flat, &view, 1 + p).expect("a project root projects");
        let distance = (x - 500.0).hypot(y - 500.0);
        assert!(
            close(distance, 48.0, 0.05),
            "project {p} is {distance} px from the centre; the R_IN mutant reads 72"
        );
        let theta = -PI + TAU * (p as f32 + 0.5) / p_count as f32;
        // Screen y is flipped: stage y = h/2 − mount·v.
        let expected = (500.0 + 48.0 * theta.cos(), 500.0 - 48.0 * theta.sin());
        assert!(
            close(x, expected.0, 0.05) && close(y, expected.1, 0.05),
            "project {p} at ({x}, {y}) != ({}, {}); the p/P phase mutant rotates it",
            expected.0,
            expected.1
        );
    }
}

#[wasm_bindgen_test]
fn test_flat_map_memories_stay_inside_their_project_sector() {
    // The blueprint's discriminating fixture: [0,1,0,1,0,1,1,1]. Index 6
    // declares project 1 while 6 % 2 == 0, so the index%P mutant moves it.
    let projects = [0usize, 1, 0, 1, 0, 1, 1, 1];
    let nodes = (0..8)
        .map(|i| node(i, i as f32, 0.0, projects[i]))
        .collect();
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);
    assert_eq!(flat.sectors.len(), 2);
    for (index, project) in projects.iter().enumerate() {
        assert!(
            angle_in(flat.points[index], flat.sectors[*project]),
            "node {index} is outside project {project}'s sector"
        );
    }
    assert!(
        angle_in(flat.points[6], flat.sectors[1]),
        "node 6 (declared project 1, index 6 % 2 == 0) must sit in project 1's sector; the index % P mutant puts it in sector 0"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_sector_widths_are_count_fair() {
    // Two large projects and two singletons: the singletons take the floor,
    // then the whole set is rescaled to exactly TAU.
    let counts = [100usize, 100, 1, 1];
    let mut nodes = Vec::new();
    let mut index = 0;
    for (project, &count) in counts.iter().enumerate() {
        for _ in 0..count {
            nodes.push(node(index, index as f32, 0.0, project));
            index += 1;
        }
    }
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);
    let n = 202.0f32;
    let raw: Vec<f32> = counts
        .iter()
        .map(|&count| (TAU * count as f32 / n).max(MIN_WEDGE))
        .collect();
    let sum: f32 = raw.iter().sum();
    let mut total = 0.0;
    for (p, &count) in counts.iter().enumerate() {
        let (a0, a1) = flat.sectors[p];
        let width = a1 - a0;
        let expected = raw[p] * TAU / sum;
        total += width;
        assert!(
            close(width, expected, 1e-4),
            "sector {p} width {width} != {expected}"
        );
        if count == 1 {
            // The floor lifts a singleton above its flat TAU/n share.
            assert!(
                width > TAU / n + 1e-3,
                "the singleton sector {p} was not floored: {width}"
            );
            assert!(
                close(width, MIN_WEDGE * TAU / sum, 1e-4),
                "the post-rescale floor law is MIN_WEDGE * TAU / sum"
            );
        }
    }
    assert!(close(total, TAU, 1e-4), "sector widths sum {total} != TAU");
    let (first, _) = flat.sectors[0];
    assert!(close(first, -PI, 1e-5), "sectors start at -PI");
}

#[wasm_bindgen_test]
fn test_flat_map_hand_constants() {
    // An 8-node ray (-10,-5,-3,0,3,5,10,1000): median cx = 3, so the rank order
    // is 4,5,3,2,6,1,0,7. Every band holds one node, so every angle is 0. At
    // scale 2.5, mount 120, the eight x positions are the area-law radii.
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
    let view = View {
        scale: 2.5,
        ..view()
    };
    // index -> expected x, in rank order 4,5,3,2,6,1,0,7.
    let expected = [
        (0usize, 772.21f32),
        (1, 751.98),
        (2, 705.65),
        (3, 678.01),
        (4, 602.40),
        (5, 645.20),
        (6, 729.98),
        (7, 791.03),
    ];
    for (index, x) in expected {
        let (sx, sy) = project(&flat, &view, index).expect("node projects");
        assert!(
            close(sx, x, 0.05) && close(sy, 500.0, 0.05),
            "node {index} -> ({sx}, {sy}) != ({x}, 500); scale-omitted reads 240.96, raw-angle puts 0/1 left of 500, rho-dropped puts 7 at 800"
        );
    }
}

#[wasm_bindgen_test]
fn test_flat_map_bands_are_evenly_spread() {
    // 2 projects × 600 nodes, alternating projects. Each project owns one sector
    // of half the circle and eight bands of 75, every angle inside its own
    // sector; a single global band pass would mix projects across sectors.
    let mut nodes = Vec::with_capacity(1200);
    for i in 0..1200 {
        let col = i % 40;
        let row = i / 40;
        nodes.push(node(i, col as f32, row as f32, i % 2));
    }
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);
    assert_eq!(flat.sectors.len(), 2);
    let (cx, cy) = median_of(&map);
    for project in 0..2 {
        let mut members: Vec<usize> = (0..map.nodes.len())
            .filter(|&i| map.nodes[i].3 == project)
            .collect();
        members.sort_by(|&a, &b| {
            let da = (map.nodes[a].1 - cx).hypot(map.nodes[a].2 - cy);
            let db = (map.nodes[b].1 - cx).hypot(map.nodes[b].2 - cy);
            da.total_cmp(&db).then(a.cmp(&b))
        });
        let m = members.len();
        assert_eq!(m, 600);
        let mut band_counts = [0usize; BANDS];
        for (rank, &index) in members.iter().enumerate() {
            band_counts[((rank * BANDS) / m).min(BANDS - 1)] += 1;
            assert!(
                angle_in(flat.points[index], flat.sectors[project]),
                "node {index} left project {project}'s sector; the global-pass mutant crosses sectors"
            );
        }
        for (band, &count) in band_counts.iter().enumerate() {
            assert_eq!(
                count, 75,
                "project {project} band {band} holds {count}, not 75"
            );
        }
    }
}

#[wasm_bindgen_test]
fn test_degenerate_extent_does_not_divide_by_zero() {
    let single = FlatMap::new(&map_with(&[(5.0, 5.0)]));
    assert_eq!(single.points.len(), 1);
    let norm = single.points[0].u.hypot(single.points[0].v);
    assert!(
        close(norm, 0.7272, 1e-3),
        "one node at r {norm}; a zero extent still runs the area law (0.7272), the raw-rho mutant gives NaN"
    );

    let stacked = FlatMap::new(&map_with(&vec![(5.0, 5.0); 40]));
    assert_eq!(stacked.points.len(), 40);
    let mut low = f32::MAX;
    let mut high = 0.0f32;
    for (rank, point) in stacked.points.iter().enumerate() {
        let norm = point.u.hypot(point.v);
        assert!(norm.is_finite(), "non-finite point {point:?}");
        assert!(
            close(norm, radius_law(rank, 40), 1e-5),
            "stacked node {rank} r {norm} != area law {}; the r = t mutant reads 0.5",
            radius_law(rank, 40)
        );
        low = low.min(norm);
        high = high.max(norm);
    }
    assert!(
        close(low, 0.2634, 1e-3) && close(high, 0.9941, 1e-3),
        "stacked radii span {low}..{high}, expected 0.2634..0.9941"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_is_deterministic() {
    let map = map_with(&vec![(5.0, 5.0); 40]);
    let first = FlatMap::new(&map);
    let second = FlatMap::new(&map);
    assert_eq!(
        first.points, second.points,
        "two builds of one map must be byte-identical; a HashMap sort scrambles equal distances"
    );
}

#[wasm_bindgen_test]
fn test_flat_map_is_filter_invariant() {
    // 60 project-0 nodes on a grid plus 30 project-1 extras; the extras move the
    // median and the ranks, so a map rebuilt from the kept set would move node 35.
    let mut nodes = Vec::new();
    for row in 0..6 {
        for col in 0..10 {
            let index = row * 10 + col;
            nodes.push(node(
                index,
                (1200.0 + 60.0 * col as f32) as f32,
                (1200.0 + 60.0 * row as f32) as f32,
                0,
            ));
        }
    }
    for index in 0..30 {
        nodes.push(node(60 + index, 1100.0, 1380.0, 1));
    }
    let map = map_from(nodes.clone(), Vec::new());
    let flat = FlatMap::new(&map);
    let kept_only = map_from(nodes[..60].to_vec(), Vec::new());
    let kept_flat = FlatMap::new(&kept_only);

    let view = stage_view();
    let full = project(&flat, &view, 35).expect("node 35 projects");
    let per_filter = project(&kept_flat, &view, 35).expect("node 35 in the kept map");
    let drift = (full.0 - per_filter.0).hypot(full.1 - per_filter.1);
    assert!(
        drift > 1.0,
        "a per-filter rebuild must move node 35 (> 1 px), moved {drift} px"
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
fn test_flat_projection_matches_the_hand_computed_pixels() {
    let flat = FlatMap {
        points: vec![
            FlatPoint { u: 0.0, v: 0.0 },
            FlatPoint { u: 0.5, v: 0.0 },
            FlatPoint { u: 0.0, v: -0.5 },
        ],
        ..Default::default()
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
fn test_frame_filter_gates_the_pick() {
    // Two nodes 1.2 px apart: index 0 is project 0, index 1 is project 1. A pick
    // at index 1's own pixel returns 1 unfiltered; with project 0 kept, the
    // filtered frame must return 0.
    let mut map = map_nodes(2, 0, Vec::new());
    map.nodes[1].3 = 1;
    let flat = FlatMap {
        points: vec![FlatPoint { u: 0.0, v: 0.0 }, FlatPoint { u: 0.01, v: 0.0 }],
        ..Default::default()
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
    // the later entry is the mark painted on top and owns the overplot.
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
fn test_hit_test_separates_memory_and_root_targets() {
    // A project-1 root at (300, 200) with a decoy memory 12 px away, outside the
    // 8 px pick radius. The cursor on the root must read Root(2), never the
    // memory and never None.
    let mut frame = Frame::default();
    frame.roots.push(RootVertex {
        x: 200.0,
        y: 200.0,
        r: PROFILE_R,
        root: 0,
    });
    frame.roots.push(RootVertex {
        x: 260.0,
        y: 200.0,
        r: PROJECT_R,
        root: 1,
    });
    frame.roots.push(RootVertex {
        x: 300.0,
        y: 200.0,
        r: PROJECT_R,
        root: 2,
    });
    frame.nodes.push(NodeVertex {
        x: 312.0,
        y: 200.0,
        r: 3.0,
        index: 0,
        mark: Mark::Normal,
    });
    assert_eq!(
        hit_test(&frame, 300.0, 200.0),
        Some(Hit::Root(2)),
        "a project-root click is Root(2); the folded mutant returns Node(..), the excluded mutant None"
    );
    assert_eq!(
        hit_test(&frame, 0.0, 0.0),
        None,
        "empty space picks nothing"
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
        ..Default::default()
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
        ..Default::default()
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
fn test_edge_line_width_is_one_device_pixel_at_any_dpr() {
    // The context transform is `(dpr,0,0,dpr,0,0)`, so a CSS-px width of
    // `1/dpr` strokes exactly one device pixel.
    assert!(
        (edge_line_width(1.0) - 1.0).abs() <= 1e-9,
        "dpr 1 -> 1.0, got {}",
        edge_line_width(1.0)
    );
    assert!(
        (edge_line_width(2.0) - 0.5).abs() <= 1e-9,
        "dpr 2 -> 0.5 (the shipped 1.0 mutant strokes 2 device px), got {}",
        edge_line_width(2.0)
    );
    assert!(
        (edge_line_width(1.5) - 1.0 / 1.5).abs() <= 1e-9,
        "dpr 1.5 -> 1/1.5, got {}",
        edge_line_width(1.5)
    );
    // A non-positive ratio falls back to 1.0; the unguarded `1.0 / dpr` is inf
    // at 0.0 and -0.5 at -2.0.
    assert!(
        (edge_line_width(0.0) - 1.0).abs() <= 1e-9,
        "dpr 0 -> 1.0 (the unguarded mutant gives inf), got {}",
        edge_line_width(0.0)
    );
    assert!(
        (edge_line_width(-2.0) - 1.0).abs() <= 1e-9,
        "dpr -2 -> 1.0 (the unguarded mutant gives -0.5), got {}",
        edge_line_width(-2.0)
    );
}

#[wasm_bindgen_test]
fn test_zoom_button_anchors_the_stage_centre() {
    let v = View {
        mount: 240.0,
        scale: 1.0,
        tx: 0.0,
        ty: 0.0,
        w: 800.0,
        h: 600.0,
        dpr: 2.0,
    };
    let flat = FlatMap {
        points: vec![
            FlatPoint { u: 0.0, v: 0.0 }, // base pixel (400, 300) = the stage centre
            FlatPoint {
                u: -1.25,
                v: 5.0 / 6.0,
            }, // base pixel (100, 100)
        ],
        roots: vec![],
        sectors: vec![],
    };
    let zoomed = zoom_button(v, ZOOM_STEP);
    assert!(
        close(zoomed.scale, 1.25, 1e-4),
        "one press multiplies the scale by 1.25, got {}",
        zoomed.scale
    );
    assert!(
        close(zoomed.tx, -100.0, 1e-4),
        "tx anchors at the centre: 0 + (400 - 0) * (1 - 1.25) = -100, got {}",
        zoomed.tx
    );
    assert!(
        close(zoomed.ty, -75.0, 1e-4),
        "ty anchors at the centre: 0 + (300 - 0) * (1 - 1.25) = -75, got {}",
        zoomed.ty
    );
    // The centre is the fixed point; the origin-anchored mutant moves it.
    let (cx, cy) = project(&flat, &zoomed, 0).expect("the centre stays in the view");
    assert!(
        close(cx, 400.0, 1e-3) && close(cy, 300.0, 1e-3),
        "the stage centre stays fixed, got ({cx}, {cy})"
    );
    // `(100,100)` -> `(1.25 * 100 - 100, 1.25 * 100 - 75) = (25, 50)`. The
    // `(25, 25)` mutant leaves `ty` at 0; the origin-anchored mutant gives
    // `(125, 125)`.
    let (x, y) = project(&flat, &zoomed, 1).expect("the off-centre node stays in the view");
    assert!(
        close(x, 25.0, 1e-3) && close(y, 50.0, 1e-3),
        "the off-centre node lands at (25, 50), got ({x}, {y})"
    );
    // The `zoom_about` clamp holds: a view at the ceiling stays there.
    let top = View { scale: 40.0, ..v };
    assert!(
        close(zoom_button(top, ZOOM_STEP).scale, 40.0, 1e-4),
        "a press at scale 40 clamps at 40 (the clamp-removed mutant gives 50), got {}",
        zoom_button(top, ZOOM_STEP).scale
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
    assert!(flat.roots.is_empty());
    assert!(flat.sectors.is_empty());
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(frame.nodes.len(), 0);
    assert_eq!(frame.edges.len(), 0);
    assert_eq!(frame.roots.len(), 0);
    assert_eq!(pick_frame(&frame, 200.0, 200.0, PICK_RADIUS), None);
    assert_eq!(pick_root(&frame, 200.0, 200.0, PICK_RADIUS), None);
}

#[wasm_bindgen_test]
fn test_frame_reuses_its_buffers_across_rebuilds() {
    let edges: Vec<u32> = (0..59).flat_map(|i| [i, i + 1]).collect();
    let map = map_nodes(60, 0, edges);
    let flat = FlatMap::new(&map);
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(frame.nodes.len(), 60);
    let capacities = (
        frame.nodes.capacity(),
        frame.edges.capacity(),
        frame.roots.capacity(),
        frame.hier_edges.capacity(),
    );

    let small_edges: Vec<u32> = (0..9).flat_map(|i| [i, i + 1]).collect();
    let small = map_nodes(10, 0, small_edges);
    let small_flat = FlatMap::new(&small);
    frame.build(&small, &small_flat, &view(), None, Layer::Knn, |_| {
        Mark::Normal
    });
    assert_eq!(frame.nodes.len(), 10);
    assert_eq!(
        (
            frame.nodes.capacity(),
            frame.edges.capacity(),
            frame.roots.capacity(),
            frame.hier_edges.capacity(),
        ),
        capacities,
        "a buffer was reallocated; the new Vec-per-build mutant reds"
    );
}

#[wasm_bindgen_test]
fn test_frame_emits_edges_between_kept_nodes() {
    // Four nodes, a duplicated kept-kept pair, and one filtered end each way.
    let mut map = map_nodes(4, 0, vec![0, 1, 1, 0, 0, 2, 2, 3]);
    map.nodes[2].3 = 1;
    let flat = FlatMap::new(&map);
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), Some(0), Layer::Knn, |_| Mark::Normal);
    assert_eq!(
        frame.edges.len(),
        1,
        "only the deduped kept-kept edge is emitted; the no-dedupe mutant emits 2, the filter-ignored mutant 3"
    );
}

#[wasm_bindgen_test]
fn test_frame_hierarchy_edges_link_a_root_to_each_memory() {
    let nodes = vec![
        node(0, 0.0, 0.0, 0),
        node(1, 10.0, 0.0, 0),
        node(2, 20.0, 0.0, 0),
        node(3, 30.0, 0.0, 1),
        node(4, 40.0, 0.0, 1),
    ];
    let map = map_from(nodes, Vec::new());
    let flat = FlatMap::new(&map);
    let view = view();
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view, None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(
        frame.hier_edges.len(),
        2 + 5,
        "2 profile->project edges and 5 project->memory edges"
    );

    let (bx, by) = project(&flat, &view, 4).expect("node 4 projects");
    let root = project_root(&flat, &view, 2).expect("project 1's root projects");
    let edge = frame
        .hier_edges
        .iter()
        .find(|edge| close(edge.bx, bx, 1e-4) && close(edge.by, by, 1e-4))
        .expect("node 4 has a hierarchy edge");
    assert!(
        close(edge.ax, root.0, 1e-4) && close(edge.ay, root.1, 1e-4),
        "node 4 (project 1) hangs off root 2; the root-0 and index%P mutants hang it elsewhere"
    );
}

#[wasm_bindgen_test]
fn test_frame_keeps_cross_project_knn_edges() {
    // 3 nodes: 0,1 project 0, node 2 project 1. Pairs (0,1) intra, (1,2) cross.
    let nodes = vec![
        node(0, 0.0, 0.0, 0),
        node(1, 10.0, 0.0, 0),
        node(2, 20.0, 0.0, 1),
    ];
    let map = map_from(nodes, vec![0, 1, 1, 2]);
    let flat = FlatMap::new(&map);
    let mut frame = Frame::default();
    frame.build(&map, &flat, &view(), None, Layer::Knn, |_| Mark::Normal);
    assert_eq!(frame.edges.len(), 1, "the intra pair stays in edges");
    assert_eq!(
        frame.cross_edges.len(),
        1,
        "the cross pair lives in cross_edges; the drop mutant gives 0, the merge mutant edges=2"
    );
    assert!(
        frame.focus_edges.is_empty(),
        "no selection -> no focus edges"
    );
}

#[wasm_bindgen_test]
fn test_frame_mark_radius_caps_at_scale_one_and_unlocks() {
    let map = map_nodes(1, 0, Vec::new());
    let flat = FlatMap::new(&map);
    let mut frame = Frame::default();
    let at_one = View {
        scale: 1.0,
        ..view()
    };
    frame.build(&map, &flat, &at_one, None, Layer::Knn, |_| Mark::Normal);
    assert!(
        close(frame.nodes[0].r, CAP, 1e-5),
        "degree 16 (base 6) caps at 2.5 at scale 1; the no-cap mutant reads 6"
    );

    let at_three = View {
        scale: 3.0,
        ..view()
    };
    frame.build(&map, &flat, &at_three, None, Layer::Knn, |_| Mark::Normal);
    assert!(
        close(frame.nodes[0].r, 6.0, 1e-5),
        "at scale 3 the cap unlocks to the base 6; the missing * scale mutant stays 2.5"
    );
}

#[wasm_bindgen_test]
fn test_paint_gate_schedules_one_frame_per_burst() {
    let mut gate = Default::default();
    let gate: &mut web_ui::graph_scene::PaintGate = &mut gate;
    assert!(gate.offer(10.0, 0.0), "the first offer schedules a frame");
    assert!(!gate.offer(20.0, 0.0), "the second offer coalesces");
    assert!(!gate.offer(30.0, 0.0), "the third offer coalesces");

    let mut writes = 0;
    let mut last = 0.0f32;
    // The scheduled callback:
    if let Some((tx, _)) = gate.take() {
        writes += 1;
        last = tx;
    }
    // A callback that runs after the flush writes nothing.
    if let Some((tx, _)) = gate.take() {
        writes += 1;
        last = tx;
    }
    assert_eq!(writes, 1, "the write-only-on-Some mutant writes twice");
    assert_eq!(
        last, 30.0,
        "the last move wins; the take-first mutant writes 10"
    );
    assert!(
        gate.offer(40.0, 0.0),
        "after a drain the next burst schedules exactly one more frame"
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

#[wasm_bindgen_test]
fn test_hover_ring_is_the_ring_radius_at_the_node_centre() {
    let mut frame = Frame::default();
    frame.nodes.push(NodeVertex {
        x: 40.0,
        y: 50.0,
        r: 2.5,
        index: 7,
        mark: Mark::Normal,
    });
    let (x, y, r) = hover_ring(&frame, 7).expect("node 7 is in the frame");
    assert!(
        close(x, 40.0, 1e-5) && close(y, 50.0, 1e-5),
        "the ring sits on the node centre: ({x}, {y})"
    );
    assert!(
        close(r, ring_radius(2.5), 1e-5) && !close(r, 2.5, 1e-5),
        "the ring radius is ring_radius(r), not the fill radius: {r} \
         (the `node.r` mutant reads 2.5)"
    );
}

#[wasm_bindgen_test]
fn test_hover_ring_absent_for_an_unpainted_node() {
    let mut frame = Frame::default();
    frame.nodes.push(NodeVertex {
        x: 1.0,
        y: 2.0,
        r: 3.0,
        index: 0,
        mark: Mark::Normal,
    });
    assert_eq!(
        hover_ring(&frame, 999),
        None,
        "an index the frame never painted is None; a `frame.nodes[index]` mutant panics"
    );
    assert_eq!(
        hover_ring(&frame, 1),
        None,
        "a filtered-out node is None; a Some-for-a-missing-index mutant draws a ring on empty canvas"
    );
}

#[wasm_bindgen_test]
fn test_drag_threshold_separates_a_click_from_a_pan() {
    // A 4 px drift is a click: the 3.0 mutant (today's literal) calls it a pan.
    assert!(!drag_exceeded(4.0, 0.0), "4.0 px must not be a drag");
    // Exactly the threshold is still a click: the `>=` mutant makes it a drag.
    assert!(
        !drag_exceeded(0.0, -DRAG_THRESHOLD),
        "exactly DRAG_THRESHOLD on y must be a click"
    );
    assert!(
        !drag_exceeded(DRAG_THRESHOLD, 0.0),
        "exactly DRAG_THRESHOLD on x must be a click"
    );
    // Just past the threshold is a drag: a never-true mutant (huge threshold, or `&&`) fails.
    assert!(
        drag_exceeded(DRAG_THRESHOLD + 0.01, 0.0),
        "just past the threshold is a drag"
    );
    // A click must still release inside the pick disc of the point it started on.
    assert!(
        DRAG_THRESHOLD < PICK_RADIUS,
        "the threshold must stay inside the pick radius"
    );
    // Non-finite deltas never start a pan (NaN comparisons are false).
    assert!(!drag_exceeded(f32::NAN, 0.0), "a NaN x delta is not a drag");
    assert!(!drag_exceeded(0.0, f32::NAN), "a NaN y delta is not a drag");
}

#[wasm_bindgen_test]
fn test_hover_for_keeps_the_root_out_of_the_node_slot() {
    // Root branch: the root index goes to `root`, never `node`. The `_ => None`
    // mutant gives both None; the folded-into-node mutant gives node Some(2).
    assert_eq!(
        hover_for(Some(Hit::Root(2))),
        HoverState {
            node: None,
            root: Some(2)
        },
        "a root hover fills only the root slot"
    );
    // Node branch: the node index goes to `node`, never `root` (the mutant that
    // also sets `root` gives root Some(7)).
    assert_eq!(
        hover_for(Some(Hit::Node(7))),
        HoverState {
            node: Some(7),
            root: None
        },
        "a node hover fills only the node slot"
    );
    // No hit: both slots empty.
    assert_eq!(
        hover_for(None),
        HoverState::default(),
        "a miss hovers nothing"
    );
}

#[wasm_bindgen_test]
fn test_paint_gate_coalesces_hover_offers() {
    let mut gate = PaintGate::default();
    // The first hover offer schedules; the second coalesces. The per-event
    // mutant returns true for the second and paints per move.
    assert!(
        gate.offer_hover(HoverState {
            node: Some(3),
            root: None
        }),
        "the first hover offer schedules a frame"
    );
    assert!(
        !gate.offer_hover(HoverState {
            node: None,
            root: Some(2)
        }),
        "the second hover offer coalesces"
    );
    // Channel separation: a hover offer is never stored as a pan target. The
    // conflated mutant returns Some here and would move the graph.
    assert!(
        gate.take().is_none(),
        "a hover-only burst leaves the pan slot empty"
    );
    // Last wins: the take returns the second offer. The take-first mutant
    // returns node 3.
    assert_eq!(
        gate.take_hover(),
        Some(HoverState {
            node: None,
            root: Some(2)
        }),
        "the last hover offer wins"
    );
    // Drain: the hover slot clears. The no-clear mutant returns Some twice.
    assert_eq!(gate.take_hover(), None, "the hover slot drains once");
}

#[wasm_bindgen_test]
fn test_interaction_suppression_keeps_the_hierarchy_and_marks() {
    let mut frame = Frame::default();
    frame.edges.push(EdgeVertex {
        ax: 0.0,
        ay: 0.0,
        bx: 1.0,
        by: 1.0,
    });
    frame.cross_edges.push(EdgeVertex {
        ax: 2.0,
        ay: 2.0,
        bx: 3.0,
        by: 3.0,
    });
    frame.focus_edges.push(EdgeVertex {
        ax: 4.0,
        ay: 4.0,
        bx: 5.0,
        by: 5.0,
    });
    frame.hier_edges.push(EdgeVertex {
        ax: 6.0,
        ay: 6.0,
        bx: 7.0,
        by: 7.0,
    });
    frame.nodes.push(NodeVertex {
        x: 1.0,
        y: 2.0,
        r: 1.0,
        index: 0,
        mark: Mark::Hovered,
    });
    frame.roots.push(RootVertex {
        x: 3.0,
        y: 4.0,
        r: 5.0,
        root: 0,
    });

    suppress_for_interaction(&mut frame);

    // Both memory layers are dropped: the no-op mutant leaves 1 in each.
    assert!(frame.edges.is_empty(), "the memory edge layer is dropped");
    assert!(
        frame.cross_edges.is_empty(),
        "the cross edge layer is dropped"
    );
    // The hierarchy, focus, marks and roots survive: an over-clear mutant
    // empties them.
    assert_eq!(
        frame.focus_edges.len(),
        1,
        "the focus layer is kept (an over-clear mutant gives 0)"
    );
    assert_eq!(
        frame.hier_edges.len(),
        1,
        "the hierarchy is kept (an over-clear mutant gives 0)"
    );
    assert_eq!(
        frame.nodes.len(),
        1,
        "marks are kept (a clear-everything mutant gives 0)"
    );
    assert_eq!(
        frame.roots.len(),
        1,
        "roots are kept (a clear-everything mutant gives 0)"
    );
}

#[wasm_bindgen_test]
fn test_root_hover_text_names_the_project_and_the_profile() {
    let labels = vec!["Alpha".to_string(), "Bravo".to_string()];
    // Root 1 is project 0 (`labels[root - 1]`); the `labels.get(root)` off-by-one
    // mutant returns "Bravo".
    assert_eq!(
        root_hover_text(1, "Ada", &labels),
        Some("Alpha".to_string()),
        "root 1 names project 0 (the off-by-one mutant gives Bravo)"
    );
    // Root 2 is project 1; a constant mutant returns "Alpha".
    assert_eq!(
        root_hover_text(2, "Ada", &labels),
        Some("Bravo".to_string()),
        "root 2 names project 1 (the constant mutant gives Alpha)"
    );
    // Root 0 is the profile label, not a project.
    assert_eq!(
        root_hover_text(0, "Ada", &labels),
        Some("Ada".to_string()),
        "root 0 keeps the profile label"
    );
    // Out of range names nothing; an indexing/unwrap mutant panics (a panic is a
    // test failure).
    assert_eq!(
        root_hover_text(3, "Ada", &labels),
        None,
        "an out-of-range root names nothing (no panic)"
    );
}

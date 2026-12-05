//! The pure 3-D sphere scene: the map, the camera, the frame and its pick.
//! Every test drives `web_ui::graph_scene` directly; no canvas pixel is read.
#![cfg(target_arch = "wasm32")]

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::graph::GraphMap;
use web_ui::graph_scene::{
    Camera, Frame, HORIZON_Z, Mark, NodeVertex, PICK_RADIUS, PITCH, Renderer, ScenePoint,
    SphereMap, choose_renderer, perspective_k, pick_frame, project, ring_radius, unproject,
    zoom_about,
};

fn close(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol
}

/// A one-project, `n`-node map with the given wire coordinates.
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

/// A point on the unit sphere at latitude 0 and longitude `lambda`.
fn equatorial(lambda: f32) -> ScenePoint {
    ScenePoint {
        x: lambda.sin(),
        y: 0.0,
        z: lambda.cos(),
    }
}

/// A point on the unit sphere at longitude `lambda`, latitude `phi`.
fn sphere_point(lambda: f32, phi: f32) -> ScenePoint {
    ScenePoint {
        x: phi.cos() * lambda.sin(),
        y: phi.sin(),
        z: phi.cos() * lambda.cos(),
    }
}

/// A point on the unit sphere whose rotated depth at pitch 0, yaw 0 is `z`.
fn at_depth(z: f32) -> ScenePoint {
    ScenePoint {
        x: (1.0 - z * z).max(0.0).sqrt(),
        y: 0.0,
        z,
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
fn stage_camera() -> Camera {
    Camera {
        yaw: 0.0,
        pitch: PITCH,
        mount: 376.32,
        zoom: 1.0,
        tx: 0.0,
        ty: 0.0,
        w: 1292.0,
        h: 896.0,
        dpr: 1.0,
    }
}

fn camera() -> Camera {
    Camera {
        yaw: 0.0,
        pitch: 0.0,
        mount: 120.0,
        zoom: 1.0,
        tx: 0.0,
        ty: 0.0,
        w: 400.0,
        h: 400.0,
        dpr: 1.0,
    }
}

fn scene_of(points: Vec<ScenePoint>) -> SphereMap {
    SphereMap { points }
}

#[wasm_bindgen_test]
fn test_sphere_map_points_lie_on_the_unit_sphere() {
    let mut points = Vec::new();
    for row in 0..64 {
        for col in 0..64 {
            points.push((col as f32, row as f32));
        }
    }
    let map = map_with(&points);
    let scene = SphereMap::new(&map);
    assert_eq!(scene.points.len(), 64 * 64);
    for (index, point) in scene.points.iter().enumerate() {
        let norm = (point.x * point.x + point.y * point.y + point.z * point.z).sqrt();
        assert!(
            close(norm, 1.0, 1e-4),
            "node {index} is off the unit sphere: norm {norm}"
        );
    }
}

#[wasm_bindgen_test]
fn test_projection_matches_the_hand_computed_pixels() {
    let scene = scene_of(vec![
        equatorial(0.0),
        equatorial(0.2 * PI),
        equatorial(1.25),
    ]);
    let camera = camera();

    let (sx, sy) = project(&scene, &camera, 0).expect("lambda 0 is in front");
    assert!(
        close(sx, 200.00, 0.01) && close(sy, 200.00, 0.01),
        "lambda 0 -> ({sx}, {sy})"
    );

    let (sx, sy) = project(&scene, &camera, 1).expect("lambda 0.2pi is in front");
    assert!(
        close(sx, 288.42, 0.01) && close(sy, 200.00, 0.01),
        "lambda 0.2pi -> ({sx}, {sy})"
    );

    let (sx, sy) = project(&scene, &camera, 2).expect("lambda 1.25 is in front");
    assert!(
        close(sx, 323.62, 0.01) && close(sy, 200.00, 0.01),
        "lambda 1.25 -> ({sx}, {sy})"
    );

    // Yaw 60 deg on the lambda 0 node: x1 = sin 60, z1 = cos 60, k = 4/3.5.
    let turned = Camera {
        yaw: 60.0f32.to_radians(),
        ..camera
    };
    let (sx, sy) = project(&scene, &turned, 0).expect("yaw 60 keeps it in front");
    assert!(
        close(sx, 318.77, 0.01) && close(sy, 200.00, 0.01),
        "yaw 60 -> ({sx}, {sy})"
    );
}

#[wasm_bindgen_test]
fn test_projection_with_pitch_matches_the_hand_computed_pixel() {
    // A direct scene point at latitude 0.2014: the camera's pitch term is the
    // subject, so the map cannot supply it. p = (0, 0.2000412, 0.9797875),
    // y2 = py·cosP − pz·sinP = −0.060363, z2 = 0.998177, k = 4/(4 − z2).
    let scene = scene_of(vec![sphere_point(0.0, 0.2014)]);
    let camera = stage_camera();
    let (sx, sy) = project(&scene, &camera, 0).expect("the point is in front");
    assert!(
        close(sx, 646.00, 0.5) && close(sy, 478.27, 0.5),
        "the point -> ({sx}, {sy}); the pitch-term-add mutant or the plus-screen-y mutant fails here"
    );
}

#[wasm_bindgen_test]
fn test_azimuthal_map_puts_the_median_node_at_the_stage_centre() {
    // The 60-grid's coordinate median is (1500, 1380) — sorted x index 30 is
    // column 5, sorted y index 30 is row 3 — so node 35 is the pole.
    let scene = SphereMap::new(&grid_map(6, 10, 60.0));
    let camera = stage_camera();
    let (sx, sy) = project(&scene, &camera, 35).expect("the pole is in front");
    assert!(
        close(sx, 646.00, 0.5) && close(sy, 448.00, 0.5),
        "node 35 -> ({sx}, {sy}); dropping the pitch pre-rotation puts it 128.41 px low"
    );
}

#[wasm_bindgen_test]
fn test_azimuthal_map_is_monotone_in_radius() {
    // Nodes 35/45/55 share az = π/2 with map radii 0 / 60/349.857 / 120/349.857.
    // Distance is measured from the stage centre (w/2, h/2), which is where the
    // pole must land — measuring from `project(35)` would make d(35) ≡ 0 and let
    // any map pass.
    let scene = SphereMap::new(&grid_map(6, 10, 60.0));
    let camera = stage_camera();
    let (cx, cy) = (camera.w / 2.0, camera.h / 2.0);
    let distance = |index: usize| {
        let (sx, sy) = project(&scene, &camera, index).expect("a front node");
        ((sx - cx).powi(2) + (sy - cy).powi(2)).sqrt()
    };
    let (d35, d45, d55) = (distance(35), distance(45), distance(55));
    assert!(d35 < 0.5, "the pole sits at the centre, got {d35}");
    assert!(
        d35 < d45 && d45 < d55,
        "screen radius must grow with map radius: {d35} / {d45} / {d55}"
    );
}

#[wasm_bindgen_test]
fn test_azimuthal_map_hand_constants() {
    // A 7-node ray through the median: rmax = 10, so r = |x| / 10 and az is 0
    // or π. At r = 0.5, θ = π/3: offset = 120·sin θ·(4/(4 − cos θ)) = 118.769.
    let scene = SphereMap::new(&map_with(&[
        (-10.0, 0.0),
        (-5.0, 0.0),
        (-3.0, 0.0),
        (0.0, 0.0),
        (3.0, 0.0),
        (5.0, 0.0),
        (10.0, 0.0),
    ]));
    let camera = Camera {
        pitch: PITCH,
        ..camera()
    };
    let expect = |index: usize, sx: f32, sy: f32, why: &str| {
        let (x, y) = project(&scene, &camera, index)
            .unwrap_or_else(|| panic!("{why}: culled, expected ({sx}, {sy})"));
        assert!(
            close(x, sx, 0.01) && close(y, sy, 0.01),
            "{why}: ({x}, {y}) != ({sx}, {sy})"
        );
    };
    expect(3, 200.000, 200.000, "the median is the pole");
    expect(4, 286.394, 200.000, "r = 0.3, az = 0");
    expect(5, 318.769, 200.000, "r = 0.5, az = 0");
    expect(1, 81.231, 200.000, "r = 0.5, az = π");
    expect(2, 113.606, 200.000, "r = 0.3, az = π");
    assert!(
        project(&scene, &camera, 0).is_none(),
        "r = 1 maps to the antipode and the horizon culls it"
    );
    assert!(
        project(&scene, &camera, 6).is_none(),
        "r = 1 maps to the antipode and the horizon culls it"
    );
}

#[wasm_bindgen_test]
fn test_perspective_k_definition() {
    assert!(close(perspective_k(1.0), 1.33333, 1e-4));
    assert!(close(perspective_k(0.25), 1.06667, 1e-4));
    assert!(close(perspective_k(0.0), 1.0, 1e-6));
    assert!(close(perspective_k(-0.5), 0.88889, 1e-4));
}

#[wasm_bindgen_test]
fn test_horizon_cull_at_one_over_d() {
    let camera = camera();
    let frame_at = |z: f32| {
        let scene = scene_of(vec![at_depth(z)]);
        let map = map_nodes(1, 0, Vec::new());
        let mut frame = Frame::default();
        frame.build(
            &map,
            &scene,
            &camera,
            None,
            web_ui::graph::Layer::Knn,
            |_| Mark::Normal,
        );
        frame
    };

    let at_horizon = scene_of(vec![at_depth(HORIZON_Z)]);
    assert!(
        project(&at_horizon, &camera, 0).is_none(),
        "a point exactly at z = 1/D is culled"
    );
    assert_eq!(
        frame_at(HORIZON_Z).nodes.len(),
        0,
        "nothing is emitted at the horizon"
    );

    let above = scene_of(vec![at_depth(0.26)]);
    assert!(
        project(&above, &camera, 0).is_some(),
        "z = 0.26 is in front"
    );
    assert_eq!(frame_at(0.26).nodes.len(), 1, "z = 0.26 is emitted");
}

#[wasm_bindgen_test]
fn test_fade_alpha_is_monotone_above_the_horizon() {
    let camera = camera();
    let alpha_at = |z: f32| {
        let scene = scene_of(vec![at_depth(z)]);
        let map = map_nodes(1, 0, Vec::new());
        let mut frame = Frame::default();
        frame.build(
            &map,
            &scene,
            &camera,
            None,
            web_ui::graph::Layer::Knn,
            |_| Mark::Normal,
        );
        frame.nodes[0].alpha
    };
    assert!(close(alpha_at(0.26), 0.1667, 1e-3), "z = 0.26 alpha");
    assert!(close(alpha_at(0.28), 0.5, 1e-3), "z = 0.28 alpha");
    assert!(close(alpha_at(0.31), 1.0, 1e-3), "z = 0.31 alpha");
    assert!(alpha_at(0.26) < alpha_at(0.28), "alpha ramps with depth");
}

#[wasm_bindgen_test]
fn test_frame_paints_far_to_near() {
    // Insertion is near-first: index 0 has z 0.90, index 1 has z 0.55.
    let scene = scene_of(vec![at_depth(0.90), at_depth(0.55)]);
    let map = map_nodes(2, 0, Vec::new());
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(frame.nodes.len(), 2);
    assert_eq!(frame.nodes[0].index, 1, "the far node is painted first");
    assert_eq!(frame.nodes[1].index, 0, "the near node is painted last");
}

#[wasm_bindgen_test]
fn test_depth_sort_is_stable_for_equal_z() {
    const LEVELS: [f32; 3] = [0.26, 0.28, 0.30];
    let points: Vec<ScenePoint> = (0..300).map(|index| at_depth(LEVELS[index % 3])).collect();
    let scene = scene_of(points);
    let map = map_nodes(300, 0, Vec::new());
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(frame.nodes.len(), 300);
    // Equal z groups are contiguous and index-ascending (a stable sort).
    for pair in frame.nodes.windows(2) {
        if close(pair[0].alpha, pair[1].alpha, 1e-6) {
            assert!(
                pair[0].index < pair[1].index,
                "equal-depth tie reordered: {} then {}",
                pair[0].index,
                pair[1].index
            );
        }
    }
}

#[wasm_bindgen_test]
fn test_frame_filter_gates_the_pick() {
    // Two nearly overlapping nodes: index 0 far (project 0), index 1 near
    // (project 1). Pick at their midpoint is a screen tie, so the nearer depth
    // wins — unless the near node is filtered out first.
    let scene = scene_of(vec![sphere_point(0.25, 0.0), sphere_point(0.20, 0.0)]);
    let camera = camera();
    let a = project(&scene, &camera, 0).expect("far node is in front");
    let b = project(&scene, &camera, 1).expect("near node is in front");
    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);

    let mut map = map_nodes(1, 0, Vec::new());
    map.nodes.push(map.nodes[0].clone());
    map.nodes[1].3 = 1;

    let mut filtered = Frame::default();
    filtered.build(
        &map,
        &scene,
        &camera,
        Some(0),
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(
        pick_frame(&filtered, mid.0, mid.1, PICK_RADIUS),
        Some(0),
        "the filtered-out near node must not be pickable"
    );

    let mut unfiltered = Frame::default();
    unfiltered.build(
        &map,
        &scene,
        &camera,
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(
        pick_frame(&unfiltered, mid.0, mid.1, PICK_RADIUS),
        Some(1),
        "without the filter the screen tie goes to the nearer depth"
    );
}

#[wasm_bindgen_test]
fn test_pick_returns_the_nearest_screen_node_within_the_radius() {
    let mut frame = Frame::default();
    frame.w = 400;
    frame.h = 400;
    frame.nodes.push(NodeVertex {
        x: 220.0,
        y: 200.0,
        r: 6.0,
        alpha: 1.0,
        index: 0,
        mark: Mark::Normal,
    });
    frame.nodes.push(NodeVertex {
        x: 205.0,
        y: 200.0,
        r: 6.0,
        alpha: 1.0,
        index: 1,
        mark: Mark::Normal,
    });
    assert_eq!(
        pick_frame(&frame, 200.0, 200.0, PICK_RADIUS),
        Some(1),
        "the 5 px node wins over the 20 px one"
    );
    assert_eq!(pick_frame(&frame, 0.0, 0.0, PICK_RADIUS), None);
}

#[wasm_bindgen_test]
fn test_pick_ties_go_to_the_nearer_depth() {
    // Two nodes on one pixel. Far is painted first, near last; the tie must
    // resolve to the later (nearer) buffer entry.
    let mut frame = Frame::default();
    frame.nodes.push(NodeVertex {
        x: 200.0,
        y: 200.0,
        r: 6.0,
        alpha: 1.0,
        index: 0,
        mark: Mark::Normal,
    });
    frame.nodes.push(NodeVertex {
        x: 200.0,
        y: 200.0,
        r: 6.0,
        alpha: 1.0,
        index: 1,
        mark: Mark::Normal,
    });
    assert_eq!(pick_frame(&frame, 200.0, 200.0, PICK_RADIUS), Some(1));
}

#[wasm_bindgen_test]
fn test_unproject_inverts_the_projection_at_every_yaw() {
    // 16×16 lattice, step 20: median (1360, 1360) (index 128 of 256), rmax =
    // hypot(160, 160) = 226.274 (corner (1200, 1200)), so the horizon sits at
    // r = 0.6124 → 138.6 world units. Measured visible counts: 145/109/36/94 at
    // yaw 0/90/180/270 (256 nodes) — the 36 at yaw 180 still clears the `> 20`
    // guard the 6×10 grid failed (8/60 there).
    let scene = SphereMap::new(&grid_map(16, 16, 20.0));
    for yaw in [0.0, FRAC_PI_2, PI, 3.0 * FRAC_PI_2, TAU] {
        let camera = Camera {
            yaw,
            ..stage_camera()
        };
        let mut projected = 0;
        for (index, point) in scene.points.iter().enumerate() {
            let Some((sx, sy)) = project(&scene, &camera, index) else {
                continue;
            };
            projected += 1;
            let back = unproject(&camera, sx, sy).expect("a projected point unprojects");
            let drift = ((back.x - point.x).powi(2)
                + (back.y - point.y).powi(2)
                + (back.z - point.z).powi(2))
            .sqrt();
            assert!(drift <= 1e-3, "yaw {yaw} node {index} drifted {drift}");
        }
        assert!(projected > 20, "yaw {yaw} only projected {projected} nodes");
    }
}

#[wasm_bindgen_test]
fn test_zoom_about_keeps_the_node_under_the_cursor() {
    let camera = camera();
    let cursor = (300.0, 200.0);
    let before = unproject(&camera, cursor.0, cursor.1).expect("inside the silhouette");
    let zoomed = zoom_about(camera, cursor, 1.197);
    assert!(
        close(zoomed.zoom, 1.197, 1e-5),
        "zoom = 1.197, got {}",
        zoomed.zoom
    );
    let scene = scene_of(vec![before]);
    let (sx, sy) = project(&scene, &zoomed, 0).expect("the anchor stays in front");
    assert!(
        close(sx, cursor.0, 0.5) && close(sy, cursor.1, 0.5),
        "the anchored point drifted to ({sx}, {sy}); the affine zoom drifts 19.7 px"
    );
}

#[wasm_bindgen_test]
fn test_zoom_about_clamps_and_keeps_the_anchor() {
    let camera = camera();
    let cursor = (300.0, 200.0);
    let before = unproject(&camera, cursor.0, cursor.1).expect("inside the silhouette");
    let zoomed = zoom_about(camera, cursor, 1000.0);
    assert!(
        close(zoomed.zoom, 40.0, 1e-5),
        "zoom clamps at 40, got {}",
        zoomed.zoom
    );
    let scene = scene_of(vec![before]);
    let (sx, sy) = project(&scene, &zoomed, 0).expect("the anchor stays in front");
    assert!(
        close(sx, cursor.0, 0.5) && close(sy, cursor.1, 0.5),
        "anchor drifted"
    );
}

#[wasm_bindgen_test]
fn test_zoom_about_outside_the_silhouette_zooms_about_the_centre() {
    let camera = camera();
    let corner = (399.0, 1.0);
    assert!(
        unproject(&camera, corner.0, corner.1).is_none(),
        "the top-right corner is outside the sphere"
    );
    let zoomed = zoom_about(camera, corner, 1.2);
    assert!(
        close(zoomed.zoom, 1.2, 1e-5),
        "zoom = 1.2, got {}",
        zoomed.zoom
    );
    assert!(
        close(zoomed.tx, 0.0, 0.5) && close(zoomed.ty, 0.0, 0.5),
        "the centre anchor must not pan: tx {} ty {}",
        zoomed.tx,
        zoomed.ty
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
    let scene = SphereMap::new(&map);
    assert!(scene.points.is_empty());
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(frame.nodes.len(), 0);
    assert_eq!(frame.edges.len(), 0);
    assert_eq!(pick_frame(&frame, 200.0, 200.0, PICK_RADIUS), None);
}

#[wasm_bindgen_test]
fn test_degenerate_extent_does_not_divide_by_zero() {
    let single = SphereMap::new(&map_with(&[(5.0, 5.0)]));
    assert_eq!(single.points.len(), 1);
    assert_finite_unit(&single.points);

    let stacked = SphereMap::new(&map_with(&vec![(5.0, 5.0); 40]));
    assert_eq!(stacked.points.len(), 40);
    assert_finite_unit(&stacked.points);
}

fn assert_finite_unit(points: &[ScenePoint]) {
    for point in points {
        assert!(
            point.x.is_finite() && point.y.is_finite() && point.z.is_finite(),
            "non-finite point {point:?}"
        );
        let norm = (point.x * point.x + point.y * point.y + point.z * point.z).sqrt();
        assert!(close(norm, 1.0, 1e-4), "norm {norm}");
    }
}

#[wasm_bindgen_test]
fn test_frame_reuses_its_buffers_across_rebuilds() {
    let points: Vec<ScenePoint> = (0..60)
        .map(|index| equatorial(index as f32 * 0.01))
        .collect();
    let scene = scene_of(points);
    let map = map_nodes(60, 0, Vec::new());
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(frame.nodes.len(), 60);
    let capacity = frame.nodes.capacity();

    let small_scene = scene_of(
        (0..10)
            .map(|index| equatorial(index as f32 * 0.01))
            .collect(),
    );
    let small_map = map_nodes(10, 0, Vec::new());
    frame.build(
        &small_map,
        &small_scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(frame.nodes.len(), 10);
    assert_eq!(
        frame.nodes.capacity(),
        capacity,
        "the node buffer was reallocated"
    );
}

#[wasm_bindgen_test]
fn test_frame_draws_only_front_front_edges() {
    // 0,1 front; 2,3 culled. Edges: front-front, front-back, back-back.
    let scene = scene_of(vec![
        at_depth(0.8),
        at_depth(0.7),
        at_depth(-0.5),
        at_depth(-0.6),
    ]);
    let map = map_nodes(4, 0, vec![0, 1, 0, 2, 2, 3]);
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!(frame.edges.len(), 1, "only the front-front edge is emitted");
}

#[wasm_bindgen_test]
fn test_frame_carries_dpr_and_device_size() {
    let scene = scene_of(vec![equatorial(0.0)]);
    let map = map_nodes(1, 0, Vec::new());
    let camera = Camera {
        w: 800.0,
        h: 600.0,
        dpr: 2.0,
        mount: 240.0,
        ..camera()
    };
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera,
        None,
        web_ui::graph::Layer::Knn,
        |_| Mark::Normal,
    );
    assert_eq!((frame.w, frame.h), (1600, 1200));
    assert!(close(frame.dpr, 2.0, 1e-6));
    let (sx, _) = project(&scene, &camera, 0).expect("centre node");
    assert!(
        close(frame.nodes[0].x, sx, 1e-4),
        "vertex x stays CSS px: {} vs {sx}",
        frame.nodes[0].x
    );
}

#[wasm_bindgen_test]
fn test_mount_for_is_two_fifths_of_the_short_side() {
    assert!(close(Camera::mount_for(1292.0, 896.0), 376.32, 1e-3));
    assert!(close(Camera::mount_for(800.0, 100.0), 42.0, 1e-3));
    assert_eq!(Camera::mount_for(0.0, 0.0), 0.0);
}

#[wasm_bindgen_test]
fn test_frame_marks_the_state_for_the_ring() {
    let scene = scene_of(vec![
        at_depth(0.9),
        at_depth(0.8),
        at_depth(0.7),
        at_depth(0.6),
        at_depth(0.5),
    ]);
    let map = map_nodes(5, 0, Vec::new());
    let marks = [
        Mark::Normal,
        Mark::Hovered,
        Mark::Selected,
        Mark::Knn,
        Mark::Pinned,
    ];
    let mut frame = Frame::default();
    frame.build(
        &map,
        &scene,
        &camera(),
        None,
        web_ui::graph::Layer::Knn,
        |index| marks[index as usize],
    );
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
fn test_choose_renderer_prefers_webgl2_and_falls_back() {
    assert_eq!(choose_renderer(true), Renderer::WebGl2);
    assert_eq!(choose_renderer(false), Renderer::Canvas2d);
}

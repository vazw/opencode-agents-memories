//! The force-directed Memory Explorer Graph's pure core. Every test drives the
//! public `web_ui::graph` seams; no canvas pixel is asserted.
#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::graph::{
    DragState, GraphMap, Grid, MAX_RASTER_PX, OVL_MAX_PX, RasterPlan, RebuildCause, SPIN_3D,
    Transform, detail_request, keeps_node, neighbours, observe_size, overlay_px, pan_needs_rebuild,
    pick_world, preview_affine, raster_plan, rebuilds_after, spin_distance, spin_project,
    spin_screen, spin_tilt, spin_transform, spin_unproject, visible, visible_edges, wheel_factor,
    zoom_at_spun,
};

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3
}

#[wasm_bindgen_test]
fn test_to_screen_and_to_world_are_inverse() {
    let t = Transform {
        scale: 2.5,
        tx: -120.0,
        ty: 40.0,
    };
    let (sx, sy) = t.to_screen((37.0, 91.0));
    let (wx, wy) = t.to_world((sx, sy));
    assert!(
        close(wx, 37.0) && close(wy, 91.0),
        "round trip drifted: ({wx}, {wy})"
    );
    // The mutant drops `tx`/`ty` from `to_world`; the round trip then lands at
    // the untranslated world point, not (37, 91).
    assert!(
        !close(t.to_world((37.0, 91.0)).0, 37.0),
        "to_world must undo the translation"
    );
    assert_eq!(t.to_screen((0.0, 0.0)), (-120.0, 40.0));
}

#[wasm_bindgen_test]
fn test_zoom_at_keeps_the_world_point_under_the_cursor() {
    let t = Transform {
        scale: 1.0,
        tx: 0.0,
        ty: 0.0,
    };
    let cursor = (400.0, 300.0);
    let before = t.to_world(cursor);
    let after = t.zoom_at(cursor, 1.5);
    let world = after.to_world(cursor);
    assert!(
        close(world.0, before.0) && close(world.1, before.1),
        "the world point under the cursor moved: {before:?} -> {world:?}"
    );
    assert!(close(after.scale, 1.5), "factor 1.5 gives scale 1.5");
    // The mutant scales without correcting the translation: the cursor then
    // sits over world `before / 1.5`, not `before`.
    let uncorrected = Transform {
        scale: 1.5,
        tx: 0.0,
        ty: 0.0,
    };
    assert!(
        !close(uncorrected.to_world(cursor).0, before.0),
        "the uncorrected translation is observably different"
    );
}

#[wasm_bindgen_test]
fn test_zoom_clamps_scale() {
    let mut inward = Transform::default();
    for _ in 0..200 {
        inward = inward.zoom_at((100.0, 100.0), 1.2);
    }
    assert!(
        close(inward.scale, 40.0),
        "scale clamps at 40: {}",
        inward.scale
    );

    let mut outward = Transform::default();
    for _ in 0..200 {
        outward = outward.zoom_at((100.0, 100.0), 0.8);
    }
    assert!(
        close(outward.scale, 0.05),
        "scale clamps at 0.05: {}",
        outward.scale
    );

    // The wheel's own factor: one notch up zooms in, one notch down zooms out.
    assert!(wheel_factor(-120.0) > 1.0, "wheel up zooms in");
    assert!(wheel_factor(120.0) < 1.0, "wheel down zooms out");
}

#[wasm_bindgen_test]
fn test_preview_affine_maps_the_baked_bitmap_onto_the_live_transform() {
    // baked at scale 1 origin, live at (2, -100, -50), a 200/100 margin pair.
    let baked = Transform {
        scale: 1.0,
        tx: 0.0,
        ty: 0.0,
    };
    let live = Transform {
        scale: 2.0,
        tx: -100.0,
        ty: -50.0,
    };
    let (k, bx, by) = preview_affine(baked, live, 200.0, 100.0);
    assert!(close(k, 2.0), "k = live.scale / baked.scale, got {k}");
    assert!(
        close(bx, -300.0),
        "bx = 200*(1-2) + (-100) - 2*0 = -300, got {bx}"
    );
    // The mutant uses margin_x for both axes: by = 200*(1-2) + (-50) = -250.
    assert!(
        close(by, -150.0),
        "by = 100*(1-2) + (-50) - 2*0 = -150, got {by}"
    );
}

#[wasm_bindgen_test]
fn test_preview_affine_scale_is_the_live_over_baked_ratio() {
    let baked = Transform {
        scale: 0.5,
        tx: 0.0,
        ty: 0.0,
    };
    let live = Transform {
        scale: 2.0,
        tx: 0.0,
        ty: 0.0,
    };
    let (k, _, _) = preview_affine(baked, live, 200.0, 100.0);
    // The mutant returns `live.scale` (2.0), not the ratio (4.0).
    assert!(close(k, 4.0), "k = 2.0 / 0.5 = 4, got {k}");
}

#[wasm_bindgen_test]
fn test_preview_affine_is_identity_at_the_bake() {
    let bake = Transform {
        scale: 0.334,
        tx: 40.0,
        ty: -7.0,
    };
    let (k, bx, by) = preview_affine(bake, bake, 200.0, 100.0);
    assert!(close(k, 1.0), "identity scale, got {k}");
    // Dropping the `-k*baked.tx` term gives bx 40; a leftover margin gives 200.
    assert!(close(bx, 0.0), "identity bx, got {bx}");
    assert!(close(by, 0.0), "identity by, got {by}");
}

#[wasm_bindgen_test]
fn test_grid_hit_returns_the_nearest_node_within_radius() {
    let grid = Grid::new(&[(0.0, 0.0), (5.0, 0.0)], 8.0);
    assert_eq!(
        grid.hit(4.0, 0.0, 8.0),
        Some(1),
        "the nearest node inside the radius wins, not the first in cell order"
    );
    assert_eq!(grid.hit(2.4, 0.0, 8.0), Some(0), "2.4 is nearer to 0");
}

#[wasm_bindgen_test]
fn test_grid_hit_returns_none_outside_radius() {
    let grid = Grid::new(&[(0.0, 0.0)], 8.0);
    assert_eq!(grid.hit(50.0, 0.0, 8.0), None, "the radius is enforced");
}

#[wasm_bindgen_test]
fn test_grid_hit_filtered_skips_a_nearer_hidden_node() {
    // Node 0 is nearer the query (distance 1) but rejected; node 1 is at
    // distance 4 and accepted. A predicate-ignoring implementation returns 0.
    let grid = Grid::new(&[(0.0, 0.0), (5.0, 0.0)], 8.0);
    assert_eq!(
        grid.hit_filtered(1.0, 0.0, 8.0, |index| index == 1),
        Some(1),
        "a rejected nearer node must not shadow the accepted one"
    );
}

#[wasm_bindgen_test]
fn test_grid_hit_filtered_returns_none_when_every_node_in_radius_is_hidden() {
    let grid = Grid::new(&[(0.0, 0.0)], 8.0);
    assert_eq!(
        grid.hit_filtered(0.0, 0.0, 8.0, |_| false),
        None,
        "rejected candidates never become a hit"
    );
}

#[wasm_bindgen_test]
fn test_filter_predicate_keeps_every_node_when_unfiltered() {
    assert_eq!(visible(&[0, 1, 2], None), vec![true, true, true]);
}

#[wasm_bindgen_test]
fn test_filter_predicate_matches_project_index_only() {
    assert_eq!(
        visible(&[0, 1, 0, 2], Some(1)),
        vec![false, true, false, false],
        "the filter compares each node's project index, never its own index"
    );
}

// Slot 3 is the project, slot 4 the type. Both nodes keep them disagreeing so
// a predicate that reads the type slot answers `true` for node 0 under Bravo.
fn two_project_map() -> GraphMap {
    let wire = r#"{"version":"0123456789ab","nodes":[["a",1.5,2.5,0,1,0,3,"ex"],["b",5.5,2.5,1,0,0,2,"ey"]],"projects":[{"tag":"t0","label":"Alpha","count":1},{"tag":"t1","label":"Bravo","count":1}],"types":["fact","decision"],"edges":[],"tagEdges":[]}"#;
    serde_json::from_str(wire).expect("the wire shape decodes")
}

#[wasm_bindgen_test]
fn test_keeps_node_filters_on_the_project_slot() {
    let map = two_project_map();
    assert!(
        !keeps_node(&map, Some(1), 0),
        "node 0 is project 0, type 1: a type-slot predicate would keep it"
    );
    assert!(keeps_node(&map, Some(1), 1), "node 1 is project 1");
    assert!(keeps_node(&map, None, 0), "no filter keeps every node");
    assert!(
        !keeps_node(&map, Some(2), 0),
        "a filter past the last project keeps nothing"
    );
    assert!(!keeps_node(&map, None, 9), "a missing node is not kept");
}

#[wasm_bindgen_test]
fn test_keeps_node_agrees_with_visible() {
    let map = two_project_map();
    let projects: Vec<usize> = map.nodes.iter().map(|node| node.3).collect();
    for filter in [None, Some(0), Some(1)] {
        let drawn = visible(&projects, filter);
        for index in 0..map.nodes.len() {
            assert_eq!(
                keeps_node(&map, filter, index),
                drawn[index],
                "the pick and the draw must agree on node {index} under {filter:?}"
            );
        }
    }
}

#[wasm_bindgen_test]
fn test_neighbours_lists_both_directions() {
    assert_eq!(neighbours(&[0, 1, 1, 2], 3, 1), vec![0, 2]);
    assert_eq!(neighbours(&[0, 1, 1, 2], 3, 0), vec![1]);
}

#[wasm_bindgen_test]
fn test_visible_edges_require_both_endpoints_visible() {
    assert_eq!(
        visible_edges(&[0, 1, 0, 2], &[true, false, true]),
        vec![0, 2]
    );
}

#[wasm_bindgen_test]
fn test_detail_request_fills_the_memory_id() {
    let spec = detail_request("a/b c");
    assert_eq!(spec.method, "GET");
    assert_eq!(
        spec.path, "/api/memories/a%2Fb%20c",
        "the id is percent-encoded into the template"
    );
    assert!(spec.query.is_empty(), "the detail read carries no query");
}

#[wasm_bindgen_test]
fn test_raster_plan_is_viewport_sized_and_bounded() {
    let one = raster_plan(1600.0, 1000.0, 1.0);
    assert!(close(one.base_dpr, 1.0));
    assert_eq!((one.w, one.h), (2400, 1500));
    assert_eq!(one.w as u64 * one.h as u64, 3_600_000);
    assert_eq!(format!("{:.1}", one.mem_mb), "30.8");

    let two = raster_plan(1600.0, 1000.0, 2.0);
    assert!(close(two.base_dpr, 2.0));
    assert_eq!((two.w, two.h), (4800, 3000));
    assert_eq!(two.w as u64 * two.h as u64, 14_400_000);
    assert!(
        close(two.px_per_world, 0.5),
        "px_per_world = fit(1600x1000) * base_dpr = 0.25 * 2; it pins the call args, not the bitmap"
    );
    assert_eq!(format!("{:.1}", two.mem_mb), "93.2");
}

#[wasm_bindgen_test]
fn test_raster_plan_falls_the_ladder() {
    // The css box, not the 2560x1600 window whose stage is 2252x1496.
    let plan = raster_plan(2560.0, 1600.0, 2.0);
    assert!(
        close(plan.base_dpr, 1.25),
        "requested 2 at a 1.5x-margin box falls to 1.25 (the mutant ignores the margin: 1.5)"
    );
    assert_eq!((plan.w, plan.h), (4800, 3000));
    assert_eq!(plan.w as u64 * plan.h as u64, 14_400_000);
    assert_eq!(format!("{:.1}", plan.mem_mb), "93.2");
}

#[wasm_bindgen_test]
fn test_raster_plan_never_exceeds_the_cap() {
    let plan = raster_plan(6000.0, 3000.0, 1.0);
    assert!(
        (plan.base_dpr - 0.618_640).abs() <= 1e-5,
        "the sqrt bound caps the margin box: {}",
        plan.base_dpr
    );
    // (5567, 2783) and 15,492,961 survive by coincidence under the new rule.
    assert_eq!((plan.w, plan.h), (5567, 2783));
    assert_eq!(plan.w as u64 * plan.h as u64, 15_492_961);
    assert!(plan.w as u64 * plan.h as u64 <= MAX_RASTER_PX);
    assert_eq!(format!("{:.1}", plan.mem_mb), "99.5");

    // The cap constrains the raster box at every pure-function row and every
    // pinned stage — including the 5692x2896 stage whose margin box is
    // 37,089,072.
    let rows = [
        (1600.0, 1000.0, 1.0),
        (1600.0, 1000.0, 2.0),
        (2560.0, 1600.0, 2.0),
        (2560.0, 1440.0, 2.0),
        (2666.0, 2666.0, 1.0),
        (3840.0, 2160.0, 1.0),
        (6000.0, 3000.0, 1.0),
        (1292.0, 896.0, 1.0),
        (1292.0, 896.0, 2.0),
        (2252.0, 1496.0, 2.0),
        (2252.0, 1336.0, 2.0),
        (2358.0, 2562.0, 1.0),
        (3532.0, 2056.0, 1.0),
        (5692.0, 2896.0, 1.0),
    ];
    for (w, h, dpr) in rows {
        let plan = raster_plan(w, h, dpr);
        assert!(
            plan.w as u64 * plan.h as u64 <= MAX_RASTER_PX,
            "{w}x{h}@{dpr}: raster box {} exceeds the cap",
            plan.w as u64 * plan.h as u64
        );
        let ow = (w as f64 * plan.overlay_dpr as f64).floor() as u64;
        let oh = (h as f64 * plan.overlay_dpr as f64).floor() as u64;
        assert!(
            ow * oh <= OVL_MAX_PX,
            "{w}x{h}@{dpr}: overlay {ow}x{oh} exceeds its cap"
        );
    }

    // 15,497,352 survives by coincidence under the new rule; do not "fix" it.
    let pinned = raster_plan(5692.0, 2896.0, 1.0);
    assert_eq!(pinned.w as u64 * pinned.h as u64, 15_497_352);
    assert_eq!(format!("{:.1}", pinned.mem_mb), "99.5");
}

#[wasm_bindgen_test]
fn test_raster_plan_puts_the_margin_in_the_budget() {
    let plan = raster_plan(2237.0, 1336.0, 2.0);
    assert!(close(plan.margin_x, 559.25), "margin_x = 0.25 * 2237");
    assert!(close(plan.margin_y, 334.0), "margin_y = 0.25 * 1336");
    // The mutant budgets the css box and only stores the margin: w = 4474.
    assert_eq!(plan.w, 5033, "bitmap width comes from the 1.5x margin box");
    assert_eq!(plan.h, 3006);
    assert_eq!(plan.w as u64 * plan.h as u64, 15_129_198);
}

#[wasm_bindgen_test]
fn test_raster_plan_stays_under_the_cap_with_margin() {
    // The mutant takes the bitmap from the margin box but the sqrt bound from
    // the css box: 8279x4212 = 34,871,148, far past the cap.
    let plan = raster_plan(5692.0, 2896.0, 1.0);
    assert_eq!(
        (plan.margin_x, plan.margin_y),
        (1423.0, 724.0),
        "both margins are the 25% strip of each axis"
    );
    let bw = plan.w as u64;
    let bh = plan.h as u64;
    assert!(
        bw * bh <= 15_500_000,
        "margin box {bw}x{bh} must stay under the cap"
    );
}

#[wasm_bindgen_test]
fn test_overlay_px_is_stage_times_overlay_dpr() {
    // The mutant uses the device dpr: (1600, 1000) * 2 = 3200x2000.
    assert_eq!(overlay_px((1600.0, 1000.0), 1.5), (2400, 1500));
    assert_eq!(overlay_px((0.0, 0.0), 1.5), (1, 1), "never below one pixel");
}

#[wasm_bindgen_test]
fn test_raster_plan_overlay_is_capped() {
    let plan = raster_plan(3840.0, 2160.0, 1.0);
    let ow = (3840.0 * plan.overlay_dpr).floor() as u64;
    let oh = (2160.0 * plan.overlay_dpr).floor() as u64;
    assert!(
        ow * oh <= OVL_MAX_PX,
        "the overlay has its own cap, not base_dpr"
    );
    assert_ne!(
        ow * oh,
        8_294_400,
        "an unclamped overlay would be the base box"
    );
    // The identity, not a table value: lowering base_dpr lowers overlay_dpr too.
    assert_eq!(
        plan.mem_mb,
        (4 * plan.w as u64 * plan.h as u64 + 4 * ow * oh) as f64 / 1e6 + 10.0,
        "mem_mb = 4*base + 4*overlay + 10"
    );
}

#[wasm_bindgen_test]
fn test_pan_rebuild_threshold_is_quarter_viewport() {
    assert!(
        !pan_needs_rebuild(400.0, 0.0, 1600.0, 1000.0),
        "400 is not past 25% of 1600"
    );
    assert!(
        pan_needs_rebuild(401.0, 0.0, 1600.0, 1000.0),
        "401 is past 400"
    );
    assert!(
        !pan_needs_rebuild(0.0, 250.0, 1600.0, 1000.0),
        "250 is not past 25% of 1000"
    );
    // The mutant bounds both axes by css_w: (0, 251) would be false.
    assert!(
        pan_needs_rebuild(0.0, 251.0, 1600.0, 1000.0),
        "the y axis uses its own margin, 250"
    );
    assert!(
        pan_needs_rebuild(0.0, -401.0, 1600.0, 1000.0),
        "the bound is symmetric"
    );
}

#[wasm_bindgen_test]
fn test_rebuild_counter_counts_pan_rebases_only() {
    assert_eq!(rebuilds_after(RebuildCause::Pan, 3), 4);
    assert_eq!(rebuilds_after(RebuildCause::Filter, 3), 3);
    assert_eq!(rebuilds_after(RebuildCause::Layer, 3), 3);
    assert_eq!(rebuilds_after(RebuildCause::Zoom, 3), 3);
    assert_eq!(rebuilds_after(RebuildCause::Payload, 3), 3);
    assert_eq!(rebuilds_after(RebuildCause::Resize, 3), 3);
}

#[wasm_bindgen_test]
fn test_graph_map_decodes_the_servers_integer_pinned_node() {
    // The server emits `pinned` as the integer 0/1 (`GraphNodeDto`'s `u8`).
    let wire = r#"{"version":"0123456789ab","nodes":[["a",1.5,2.5,0,1,1,3,"ex"]],"projects":[{"tag":"t","label":"L","count":1}],"types":["fact"],"edges":[],"tagEdges":[]}"#;
    let map: GraphMap = serde_json::from_str(wire).expect("the wire shape decodes");
    assert_eq!(
        serde_json::to_value(map.nodes[0].5).expect("pinned serialises"),
        serde_json::json!(1),
        "pinned keeps the server's integer type, `0` or `1`"
    );
    assert_eq!((map.nodes[0].1, map.nodes[0].2), (1.5, 2.5));
    assert_eq!(map.tag_edges, Vec::<u32>::new());

    // A JSON boolean is the shape this decoder rejected: with `bool` in the
    // tuple the first document fails and this one decodes, so the pair pins the
    // wire type in both directions.
    let boolean = r#"{"version":"0123456789ab","nodes":[["a",1.5,2.5,0,1,true,3,"ex"]],"projects":[],"types":[],"edges":[],"tagEdges":[]}"#;
    assert!(
        serde_json::from_str::<GraphMap>(boolean).is_err(),
        "a JSON boolean pinned is not the server's shape and must not decode"
    );
}

#[wasm_bindgen_test]
fn test_raster_plan_reports_the_mount_fit() {
    let stage = raster_plan(1292.0, 896.0, 1.0);
    assert!(
        close(stage.fit, 0.224),
        "fit = min(1292, 896) / 4000, got {}",
        stage.fit
    );
    assert!(
        4000.0 * stage.fit <= 896.0 + 1e-3,
        "the 4000-unit world fits the short side"
    );
    assert!(close(raster_plan(1600.0, 1000.0, 1.0).fit, 0.25));
    // The fit is CSS px per world unit, so the dpr ladder must not move it.
    assert!(close(raster_plan(1292.0, 896.0, 2.0).fit, 0.224));
}

#[wasm_bindgen_test]
fn test_drag_rebase_measures_travel_from_the_last_commit() {
    let mut state = DragState::default();
    state.begin((200.0, 200.0), (0.0, 0.0));
    assert_eq!(
        state.travel((620.0, 200.0)),
        (420.0, 0.0),
        "travel to the commit point"
    );
    // The component commits here: transform.tx += 420, then the origin re-bases.
    state.rebase((620.0, 200.0));
    assert_eq!(
        state.travel((621.0, 200.0)),
        (1.0, 0.0),
        "a move after the commit is the travel since the commit, not since pointerdown"
    );
    let committed_tx = 420.0 + state.travel((621.0, 200.0)).0;
    assert_eq!(committed_tx, 421.0, "420 then 1, never 420 then 421");
}

#[wasm_bindgen_test]
fn test_mount_latch_survives_a_zero_size_first_observation() {
    // `publish_size`'s latch, minus the DOM. A hidden/zero-layout first frame
    // must not consume the one-shot fit, or the graph is stuck at scale 1 for
    // the rest of the session — the H1 defect through a first-frame race (H7).
    let mut plan: Option<RasterPlan> = None;
    let mut scale = 1.0f32;

    // First observation: the stage reports no usable box.
    let (stored, fit) = observe_size(plan, 0.0, 0.0, 1.0);
    plan = stored;
    if let Some(fit) = fit {
        scale = fit;
    }
    assert!(
        plan.is_none(),
        "a zero-size box stores nothing, leaving the latch free"
    );
    assert_eq!(scale, 1.0, "and must not fit from a zero box");

    // Second observation: the real stage box.
    let (stored, fit) = observe_size(plan, 1292.0, 896.0, 1.0);
    plan = stored;
    if let Some(fit) = fit {
        scale = fit;
    }
    assert!(plan.is_some(), "the real box stores its plan");
    assert!(
        close(scale, 0.224),
        "the real box must still adopt the fit, got {scale}"
    );
}

#[wasm_bindgen_test]
fn test_spin_unproject_inverts_the_projection_at_every_rest_angle() {
    // Theta 0 is *not* the identity: the tilt scales y by cos(phi) and the
    // perspective divides, so the projection must be driven as well as its
    // inverse — a projection-only test would pass a broken pair.
    let corners = [
        (-1677.75f32, -1002.0f32),
        (1677.75, -1002.0),
        (-1677.75, 1002.0),
        (1677.75, 1002.0),
        (0.0, 0.0),
    ];
    for theta in [-25.0f32, -12.5, 0.0, 12.5, 25.0] {
        let tilt = spin_tilt(theta);
        let d = spin_distance();
        for (u, v) in corners {
            let (x, y) = spin_project(u, v, theta, tilt, d);
            let (back_u, back_v) = spin_unproject(x, y, theta, tilt, d);
            assert!(
                (back_u - u).abs() <= 1e-2 && (back_v - v).abs() <= 1e-2,
                "round trip drifted at theta {theta}: ({u}, {v}) -> ({back_u}, {back_v})"
            );
        }
    }
}

#[wasm_bindgen_test]
fn test_spin_tilt_is_zero_at_rest_and_the_tilt_at_the_clamp() {
    // The +-30 samples are the clamp's discriminator: without `.min(1.0)` the
    // mutant returns 9.6 / -9.6 there. The else arm keeps the documented escape
    // hatch usable — flipping SPIN_3D must keep the suite green.
    let expected = if SPIN_3D {
        vec![
            (0.0, 0.0),
            (12.5, 4.0),
            (25.0, 8.0),
            (-25.0, 8.0),
            (30.0, 8.0),
            (-30.0, 8.0),
        ]
    } else {
        vec![
            (0.0, 0.0),
            (12.5, 0.0),
            (25.0, 0.0),
            (-25.0, 0.0),
            (30.0, 0.0),
            (-30.0, 0.0),
        ]
    };
    for (theta, want) in expected {
        assert_eq!(
            spin_tilt(theta),
            want,
            "spin_tilt({theta}) under SPIN_3D = {SPIN_3D}"
        );
    }
}

#[wasm_bindgen_test]
fn test_pick_world_round_trips_a_node_at_every_rest_angle() {
    // The case-H stage at the mount fit. Skipping the unprojection lands node 0
    // at world (1260, 1051) at 25 deg, not (1200, 1200).
    let stage = (1292.0f32, 896.0f32);
    let t = Transform {
        scale: 0.224,
        tx: 0.0,
        ty: 0.0,
    };
    let world = (1200.0f32, 1200.0f32);
    for theta in [-25.0f32, 0.0, 25.0] {
        let (px, py) = spin_screen(world, stage, (0.0, 0.0), t, theta);
        let (wx, wy) = pick_world((px, py), stage, (0.0, 0.0), t, theta);
        assert!(
            (wx - world.0).abs() <= 1e-2 && (wy - world.1).abs() <= 1e-2,
            "pick at theta {theta} landed on ({wx}, {wy})"
        );
    }
}

#[wasm_bindgen_test]
fn test_zoom_at_spun_keeps_the_world_point_under_the_cursor() {
    // Plain `zoom_at` ignores theta: at 25 deg the cursor maps to plane u 300
    // instead of 351.35, a 51.35 px drift.
    let stage = (1292.0f32, 896.0f32);
    let t = Transform {
        scale: 0.224,
        tx: 0.0,
        ty: 0.0,
    };
    let cursor = (946.0f32, 548.0f32); // 300 px right, 100 down of the centre
    let theta = 25.0f32;
    let before = pick_world(cursor, stage, (0.0, 0.0), t, theta);
    let zoomed = zoom_at_spun(t, cursor, stage, theta, 1.3);
    let after = pick_world(cursor, stage, (0.0, 0.0), zoomed, theta);
    assert!(
        (after.0 - before.0).abs() <= 1e-2 && (after.1 - before.1).abs() <= 1e-2,
        "the anchor drifted: {:?} -> {:?}",
        before,
        after
    );
}

#[wasm_bindgen_test]
fn test_spin_transform_is_todays_string_at_rest() {
    // theta 0 early-returns before SPIN_3D, spin_tilt or spin_distance is read,
    // so this string is the same on both arms — which is why flipping the hatch
    // cannot red the rest geometry cases A, D and F assert.
    assert_eq!(spin_transform(7.0, -3.0, 0.0), "translate3d(7px, -3px, 0)");
}

#[wasm_bindgen_test]
fn test_spin_transform_keeps_the_pan_inside_the_rotation() {
    // The translate is last (innermost), so it is a plane-space pan. Emitting it
    // first makes case I/3 read 200 instead of 230.5.
    assert_eq!(
        spin_transform(200.0, 37.0, 25.0),
        if SPIN_3D {
            "perspective(2200px) rotateX(8deg) rotateY(25deg) translate3d(200px, 37px, 0)"
        } else {
            "perspective(1000000px) rotateX(0deg) rotateY(25deg) translate3d(200px, 37px, 0)"
        },
        "the pan stays the innermost translate on both arms"
    );
}

//! The force-directed Memory Explorer Graph's pure core. Every test drives the
//! public `web_ui::graph` seams; no canvas pixel is asserted. The disc map and
//! scene maths live in `tests/graph_scene.rs`.
#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::graph::{
    CacheKey, DragState, GraphMap, Layer, clamp_scale, detail_request, keeps_node, map_request,
    mark_for, needs_rebuild, neighbours, tooltip_style, visible,
};
use web_ui::graph_scene::Mark;

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3
}

#[wasm_bindgen_test]
fn test_zoom_clamps_scale() {
    let mut inward = 1.0f32;
    for _ in 0..200 {
        inward = clamp_scale(inward * 1.2);
    }
    assert!(close(inward, 40.0), "scale clamps at 40: {inward}");

    let mut outward = 1.0f32;
    for _ in 0..200 {
        outward = clamp_scale(outward * 0.8);
    }
    assert!(close(outward, 0.05), "scale clamps at 0.05: {outward}");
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
fn test_map_request_is_the_graph_get() {
    let spec = map_request();
    assert_eq!(spec.method, "GET", "the map read is a GET");
    assert_eq!(
        spec.path, "/api/graph",
        "never GetMemory's /api/memories/<id>"
    );
    assert!(spec.query.is_empty() && spec.body.is_none());
}

#[wasm_bindgen_test]
fn test_mark_for_selected_beats_pinned() {
    assert_eq!(
        mark_for(4, Some(4), true, &[]),
        Mark::Selected,
        "the selected node paints Selected even when the payload pins it; dropping the first arm answers Pinned"
    );
}

#[wasm_bindgen_test]
fn test_mark_for_pinned_beats_knn() {
    assert_eq!(
        mark_for(7, None, true, &[7]),
        Mark::Pinned,
        "a pinned neighbour paints Pinned; swapping the Pinned and Knn arms answers Knn"
    );
}

#[wasm_bindgen_test]
fn test_mark_for_pinned_is_its_own_mark() {
    assert_eq!(
        mark_for(2, None, true, &[]),
        Mark::Pinned,
        "an unpinned payload must not produce Pinned; without the arm the pin is invisible"
    );
    assert_eq!(
        mark_for(2, None, false, &[]),
        Mark::Normal,
        "and a payload field 5 of 0 is Normal"
    );
}

#[wasm_bindgen_test]
fn test_mark_for_normal_and_knn() {
    assert_eq!(
        mark_for(3, None, false, &[3]),
        Mark::Knn,
        "a kNN neighbour is Knn; inverting binary_search(...).is_ok() reads Normal"
    );
    assert_eq!(mark_for(4, None, false, &[3]), Mark::Normal);
}

#[wasm_bindgen_test]
fn test_drag_state_reports_the_client_delta() {
    let mut state = DragState::default();
    state.begin((200.0, 200.0));
    let (dx, dy) = state.delta((260.0, 230.0));
    assert!(
        close(dx, 60.0) && close(dy, 30.0),
        "delta is client travel since begin: ({dx}, {dy})"
    );
    state.end();
    assert!(
        !state.delta((300.0, 300.0)).0.is_nan(),
        "a disarmed delta is still a number"
    );
}

// The thirteen `CacheKey` base values are pairwise distinct, so no invalidation
// row can pass or red for the wrong reason: a comparator that ignores one field
// cannot be masked by two fields sharing a value.
fn base() -> CacheKey {
    CacheKey {
        map_version: "v".into(),
        map_nodes: 1,
        w: 2.0,
        h: 3.0,
        dpr: 4.0,
        scale: 5.0,
        tx: 6.0,
        ty: 7.0,
        filter: Some(8),
        layer: Layer::Tags,
        selected: Some(9),
        fill: "f".into(),
        accent: "a".into(),
    }
}

#[wasm_bindgen_test]
fn test_needs_rebuild_on_the_first_build() {
    assert!(
        needs_rebuild(None, &base()),
        "nothing built yet must rebuild; a previous.map_or(false, ...) mutant leaves the canvas blank"
    );
}

#[wasm_bindgen_test]
fn test_needs_rebuild_is_false_for_an_identical_key() {
    assert!(
        !needs_rebuild(Some(&base()), &base()),
        "an identical key must blit; the always-true mutant pays the 111 ms raster on every hover"
    );
}

#[wasm_bindgen_test]
fn test_cache_key_changes_for_every_static_input() {
    let b = base();
    let values = [
        format!("{:?}", b.map_version),
        format!("{:?}", b.map_nodes),
        format!("{:?}", b.w),
        format!("{:?}", b.h),
        format!("{:?}", b.dpr),
        format!("{:?}", b.scale),
        format!("{:?}", b.tx),
        format!("{:?}", b.ty),
        format!("{:?}", b.filter),
        format!("{:?}", b.layer),
        format!("{:?}", b.selected),
        format!("{:?}", b.fill),
        format!("{:?}", b.accent),
    ];
    let unique: std::collections::HashSet<&String> = values.iter().collect();
    assert_eq!(
        unique.len(),
        values.len(),
        "the thirteen base values must be pairwise distinct: {values:?}"
    );

    // One row per field, each changing exactly that field to a value absent from
    // `base()`. The mutant for a row is that field's removal from `CacheKey`.
    let rows: [(&str, CacheKey); 13] = [
        (
            "map_version",
            CacheKey {
                map_version: "w".into(),
                ..base()
            },
        ),
        (
            "map_nodes",
            CacheKey {
                map_nodes: 2,
                ..base()
            },
        ),
        ("w", CacheKey { w: 20.0, ..base() }),
        ("h", CacheKey { h: 30.0, ..base() }),
        (
            "dpr",
            CacheKey {
                dpr: 40.0,
                ..base()
            },
        ),
        (
            "scale",
            CacheKey {
                scale: 50.0,
                ..base()
            },
        ),
        ("tx", CacheKey { tx: 60.0, ..base() }),
        ("ty", CacheKey { ty: 70.0, ..base() }),
        (
            "filter",
            CacheKey {
                filter: Some(80),
                ..base()
            },
        ),
        (
            "layer",
            CacheKey {
                layer: Layer::Knn,
                ..base()
            },
        ),
        (
            "selected",
            CacheKey {
                selected: Some(90),
                ..base()
            },
        ),
        (
            "fill",
            CacheKey {
                fill: "g".into(),
                ..base()
            },
        ),
        (
            "accent",
            CacheKey {
                accent: "b".into(),
                ..base()
            },
        ),
    ];
    assert_eq!(rows.len(), 13, "one row per CacheKey field");
    for (field, changed) in rows {
        assert_ne!(
            changed,
            base(),
            "row {field} must change its field, but the key equals base()"
        );
        assert!(
            needs_rebuild(Some(&base()), &changed),
            "a change to `{field}` must rebuild; dropping `{field}` from CacheKey reads false"
        );
        assert!(
            !needs_rebuild(Some(&base()), &base()),
            "row {field}: an unchanged key must not rebuild"
        );
    }
}

#[wasm_bindgen_test]
fn test_tooltip_style_keeps_a_mid_stage_mark_below_and_right() {
    let style = tooltip_style(800.0, 200.0, 1292.0, 896.0);
    assert_eq!(
        style, "left:812px; top:212px",
        "a mid-stage mark keeps the +12 offset and no transform; a bare max-width or stage-midpoint mutant flips it"
    );
}

#[wasm_bindgen_test]
fn test_tooltip_style_flips_right_when_a_max_width_box_would_cross_the_edge() {
    let style = tooltip_style(1000.0, 200.0, 1292.0, 896.0);
    assert_eq!(
        style, "left:988px; top:212px; transform:translateX(-100%)",
        "past the right edge the anchor moves to x - 12 and the box translates by its own width; a no-translate mutant leaves the right edge at 988 + 352"
    );
}

#[wasm_bindgen_test]
fn test_tooltip_style_flips_up_when_a_max_height_box_would_cross_the_bottom() {
    let fits = tooltip_style(200.0, 750.0, 1292.0, 896.0);
    assert_eq!(
        fits, "left:212px; top:762px",
        "750 + 108 does not cross 896, so no vertical flip; a 364 px bound over-flips"
    );
    let flips = tooltip_style(200.0, 820.0, 1292.0, 896.0);
    assert_eq!(
        flips, "left:212px; top:808px; transform:translateY(-100%)",
        "820 + 108 crosses 896 past the midpoint, so the box flips above the mark"
    );
}

#[wasm_bindgen_test]
fn test_tooltip_style_composes_both_flips_at_the_corner() {
    let style = tooltip_style(1000.0, 820.0, 1292.0, 896.0);
    assert_eq!(
        style, "left:988px; top:808px; transform:translate(-100%, -100%)",
        "both edges flip in one transform; an X-only mutant leaves bottom at 808 + h"
    );
}

#[wasm_bindgen_test]
fn test_tooltip_style_never_flips_in_the_left_half_of_a_narrow_stage() {
    let left = tooltip_style(100.0, 100.0, 300.0, 500.0);
    assert_eq!(
        left, "left:112px; top:112px",
        "a narrow stage must not flip a left-half mark off its left edge; dropping the midpoint clause emits left:88px"
    );
    let right = tooltip_style(200.0, 100.0, 300.0, 500.0);
    assert_eq!(
        right, "left:188px; top:112px; transform:translateX(-100%)",
        "past the midpoint a narrow stage still flips"
    );
}

//! The force-directed Memory Explorer Graph's pure core. Every test drives the
//! public `web_ui::graph` seams; no canvas pixel is asserted. The disc map and
//! scene maths live in `tests/graph_scene.rs`.
#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::graph::{
    DragState, GraphMap, clamp_scale, detail_request, keeps_node, neighbours, visible, wheel_factor,
};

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

    // The wheel's own factor: one notch up zooms in, one notch down zooms out.
    assert!(wheel_factor(-120.0) > 1.0, "wheel up zooms in");
    assert!(wheel_factor(120.0) < 1.0, "wheel down zooms out");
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

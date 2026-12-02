//! The Memory Explorer Graph pure helpers. Every test drives the public
//! `web_ui::graph` seams.
#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::core_screens::TagInfo;
use web_ui::graph::{PICKER_LIMIT, initial_project_tag, picker_bound_note};

fn tag(value: &str) -> TagInfo {
    TagInfo {
        tag: value.to_string(),
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
    }
}

#[wasm_bindgen_test]
fn test_graph_picker_skips_invalid_first_entry() {
    // Ordered project[]: a two-segment tag, a valid-looking tag with no
    // `mem`-style prefix, then a valid tag. Baseline (index 0) picks the first.
    let ordered = [
        tag("opencode_project_a1b2"),
        tag("project_c1c2c3d4e5f67890"),
        tag("mem_project_c1c2c3d4e5f67890"),
    ];
    assert_eq!(
        initial_project_tag(&ordered),
        Some("mem_project_c1c2c3d4e5f67890"),
        "the first VALID entry is selected, not index 0"
    );

    // Uppercase hex is rejected; the lowercase entry after it wins.
    let uppercase = [
        tag("mem_project_C1C2C3D4E5F67890"),
        tag("mem_project_c1c2c3d4e5f67890"),
    ];
    assert_eq!(
        initial_project_tag(&uppercase),
        Some("mem_project_c1c2c3d4e5f67890"),
        "uppercase hex is not a valid scope hash"
    );

    // Wrong scope (user) is rejected; the project entry after it wins.
    let wrong_scope = [
        tag("mem_user_c1c2c3d4e5f67890"),
        tag("mem_project_c1c2c3d4e5f67890"),
    ];
    assert_eq!(
        initial_project_tag(&wrong_scope),
        Some("mem_project_c1c2c3d4e5f67890"),
        "only the project scope is selectable"
    );

    // No valid entry: no selection, never a malformed fallback.
    let none_valid = [tag("project_c1c2c3d4e5f67890")];
    assert_eq!(
        initial_project_tag(&none_valid),
        None,
        "no valid entry gives no selection"
    );
}

use web_ui::agents::ProjectRow;
use web_ui::core_screens::ProfileItem;
use web_ui::graph::{Fence, graph_request, more_count, projects_spoke, workflow_spoke};

fn workflow(index: usize) -> ProfileItem {
    ProfileItem {
        description: format!("workflow {index}"),
        ..ProfileItem::default()
    }
}

fn project(index: usize) -> ProjectRow {
    ProjectRow {
        project_id: format!("/repo/{index}"),
        session_count: 0,
        milestone_count: 0,
        last_activity_at: 0,
    }
}

#[wasm_bindgen_test]
fn test_graph_workflow_spoke_shows_first_ten_without_count() {
    let eleven: Vec<ProfileItem> = (0..11).map(workflow).collect();
    let shown = workflow_spoke(&eleven);
    assert_eq!(shown.len(), 10, "exactly ten workflows are shown");
    assert_eq!(shown[0], "workflow 0");
    assert_eq!(shown[9], "workflow 9");
    assert!(
        !shown.iter().any(|line| line == "workflow 10"),
        "the eleventh workflow is never shown"
    );
}

#[wasm_bindgen_test]
fn test_graph_projects_spoke_more_available_only_on_eleventh_row() {
    let ten: Vec<ProjectRow> = (0..10).map(project).collect();
    let (shown, more) = projects_spoke(&ten);
    assert_eq!(shown.len(), 10);
    assert!(!more, "ten rows carry no more-available marker");

    let eleven: Vec<ProjectRow> = (0..11).map(project).collect();
    let (shown, more) = projects_spoke(&eleven);
    assert_eq!(shown.len(), 10, "row eleven is never rendered");
    assert!(more, "eleven rows carry the more-available marker");
    assert!(!shown.iter().any(|id| id == "/repo/10"));
}

#[wasm_bindgen_test]
fn test_graph_plus_n_shown_only_when_total_exceeds_leaves() {
    assert_eq!(more_count(24, 10), Some(14));
    assert_eq!(more_count(10, 10), None, "no +N when every row is shown");
    assert_eq!(more_count(0, 0), None);
}

#[wasm_bindgen_test]
fn test_graph_generation_fence_drops_stale_success_and_error() {
    // P starts, the selection switches to Q, Q applies, then stale P results
    // arrive: a success and an error. The applied tag stays Q.
    let mut fence = Fence::default();
    let p = fence.begin();
    let q = fence.begin();
    let mut applied: Option<&str> = None;
    if fence.apply(q) {
        applied = Some("Q");
    }
    if fence.apply(p) {
        applied = Some("P-success");
    }
    if fence.apply(p) {
        applied = Some("P-error");
    }
    assert_eq!(applied, Some("Q"), "stale P success and error are dropped");
}

#[wasm_bindgen_test]
fn test_graph_request_planner_one_fetch_per_real_change_zero_on_same_or_empty() {
    let first = graph_request(None, Some("mem_project_c1c2c3d4e5f67890"));
    assert!(first.is_some(), "the initial tag fetches once");
    assert!(
        graph_request(
            Some("mem_project_c1c2c3d4e5f67890"),
            Some("mem_project_c1c2c3d4e5f67890")
        )
        .is_none(),
        "same-tag reselect issues zero requests"
    );
    assert!(
        graph_request(Some("mem_project_c1c2c3d4e5f67890"), None).is_none(),
        "no tag issues zero graph requests"
    );
    let spec = graph_request(None, Some("mem_project_c1c2c3d4e5f67890")).expect("spec");
    assert_eq!(spec.path, "/api/graph");
    assert_eq!(
        spec.query,
        vec![(
            "tag".to_string(),
            "mem_project_c1c2c3d4e5f67890".to_string()
        )]
    );
}

#[wasm_bindgen_test]
fn test_graph_picker_bounded_note_past_200_and_initial_in_shown() {
    assert_eq!(PICKER_LIMIT, 200, "the picker cap is 200");
    assert!(
        picker_bound_note(200).is_none(),
        "exactly at the cap: no bounded note"
    );
    let note = picker_bound_note(201).expect("201 valid scopes must show the bounded note");
    assert!(note.contains("bounded"), "note names the bound: {note}");
    assert!(note.contains("200"), "note states the shown count: {note}");
    assert!(note.contains("201"), "note states the total: {note}");

    // The initial selection is the first valid entry, so it sits inside the
    // first PICKER_LIMIT valid entries that the picker renders.
    let tags: Vec<TagInfo> = (0..201)
        .map(|i| tag(&format!("mem_project_{i:016x}")))
        .collect();
    let initial = initial_project_tag(&tags).expect("a valid initial tag");
    let position = tags
        .iter()
        .position(|entry| entry.tag == initial)
        .expect("initial tag is in the served list");
    assert!(
        position < PICKER_LIMIT,
        "initial selection at index {position} must be within the first {PICKER_LIMIT} shown"
    );
}

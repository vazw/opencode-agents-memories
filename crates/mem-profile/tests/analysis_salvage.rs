//! Issue 179 W1 — per-item salve in `validate_analysis_value`.
//!
//! The analysis round must stop discarding a whole `ProfileUpdates` batch
//! because one model-authored item is out of bounds. The validator gains a
//! per-item rule pass: the offending item is reported in `dropped` (a stable
//! `(field, rule)` pair, never model text) and its siblings survive. Only the
//! payload's *shape* (non-object, array, empty object, a null top-level member,
//! a section that is not an array) stays a `ProfileError::Payload` — there is no
//! item to keep in those cases, so the round keeps its native→external fallback.
//!
//! The render/`sanitize` rows pin the same `TRAIT_MAX_CHARS` ceiling on the two
//! halves that feed a prompt: `escape_profile_text` (every rendered string) and
//! `sanitize_profile_data` (ceiling only — nothing is deleted).
//!
//! Tests:
//! - `test_salvage_keeps_five_and_drops_the_501_char_item`
//! - `test_salvage_drops_a_600_char_world_flow_step`
//! - `test_salvage_keeps_a_500_char_step`
//! - `test_salvage_drops_a_600_char_evidence_entry`
//! - `test_salvage_keeps_a_500_char_evidence_entry`
//! - `test_structural_fault_still_returns_payload_error`
//! - `test_null_top_level_member_is_structural_and_fallback_eligible`
//! - `test_element_that_is_not_an_object_is_a_per_item_drop`
//! - `test_render_clamps_a_600_char_learning_path`
//! - `test_sanitize_never_deletes_a_short_description`

use mem_profile::ProfileError;
use mem_profile::profile_context::{ProfileRenderCaps, render_profile_context};
use mem_profile::profile_store::{ProfileData, ProfileItem};
use mem_profile::validation::{
    DroppedItem, TRAIT_MAX_CHARS, sanitize_profile_data, validate_analysis_value,
};
use serde_json::{Value, json};

fn preference(description: &str) -> Value {
    json!({
        "category": "style",
        "description": description,
        "confidence": 0.5,
        "evidence": ["synthetic evidence"],
    })
}

fn item(description: &str) -> ProfileItem {
    ProfileItem {
        description: description.to_string(),
        ..Default::default()
    }
}

fn caps() -> ProfileRenderCaps {
    ProfileRenderCaps {
        preferences: 20,
        patterns: 15,
        workflows: 10,
    }
}

#[test]
fn test_salvage_keeps_five_and_drops_the_501_char_item() {
    let over_bound = "x".repeat(TRAIT_MAX_CHARS + 1);
    let preferences: Vec<Value> = (0..6)
        .map(|index| {
            if index == 2 {
                preference(&over_bound)
            } else {
                preference(&format!("Preference number {index}"))
            }
        })
        .collect();
    let payload = json!({
        "preferences": preferences,
        "patterns": [],
        "workflows": [],
    });

    let analysis = validate_analysis_value(&payload).expect("one bad item must not fail the batch");
    let kept = analysis
        .updates
        .preferences
        .expect("preferences are always Some");
    assert_eq!(kept.len(), 5, "the five valid siblings survive");
    assert_eq!(
        analysis.dropped,
        vec![DroppedItem {
            field: "preferences.description",
            rule: "too_long",
        }],
        "the offender is reported by dotted path and rule, with no index"
    );
    assert!(
        kept.iter()
            .all(|entry| entry.description.chars().count() <= TRAIT_MAX_CHARS),
        "no over-bound item survives"
    );
}

#[test]
fn test_salvage_drops_a_600_char_world_flow_step() {
    let payload = json!({
        "preferences": [],
        "patterns": [],
        "workflows": [{
            "description": "A valid workflow description",
            "steps": ["x".repeat(600)],
        }],
    });

    let analysis = validate_analysis_value(&payload).expect("the workflow is dropped alone");
    let kept = analysis
        .updates
        .workflows
        .expect("workflows are always Some");
    assert!(
        kept.is_empty(),
        "the workflow with a 600-char step is dropped"
    );
    assert_eq!(
        analysis.dropped,
        vec![DroppedItem {
            field: "workflows.steps[]",
            rule: "too_long",
        }]
    );
}

#[test]
fn test_salvage_keeps_a_500_char_step() {
    let step = "x".repeat(TRAIT_MAX_CHARS);
    let payload = json!({
        "preferences": [],
        "patterns": [],
        "workflows": [{
            "description": "A valid workflow description",
            "steps": [step],
        }],
    });

    let analysis = validate_analysis_value(&payload).expect("500 chars is inside the bound");
    let kept = analysis
        .updates
        .workflows
        .expect("workflows are always Some");
    assert_eq!(kept.len(), 1, "the bound is inclusive at 500 chars");
    assert!(analysis.dropped.is_empty());
}

#[test]
fn test_salvage_drops_a_600_char_evidence_entry() {
    let payload = json!({
        "preferences": [{
            "category": "style",
            "description": "Prefers concise answers",
            "confidence": 0.5,
            "evidence": ["x".repeat(600)],
        }],
        "patterns": [],
        "workflows": [],
    });

    let analysis = validate_analysis_value(&payload).expect("the preference is dropped alone");
    let kept = analysis
        .updates
        .preferences
        .expect("preferences are always Some");
    assert!(kept.is_empty());
    assert_eq!(
        analysis.dropped,
        vec![DroppedItem {
            field: "preferences.evidence[]",
            rule: "too_long",
        }]
    );
}

#[test]
fn test_salvage_keeps_a_500_char_evidence_entry() {
    let payload = json!({
        "preferences": [{
            "category": "style",
            "description": "Prefers concise answers",
            "confidence": 0.5,
            "evidence": ["x".repeat(TRAIT_MAX_CHARS)],
        }],
        "patterns": [],
        "workflows": [],
    });

    let analysis = validate_analysis_value(&payload).expect("500 chars is inside the bound");
    let kept = analysis
        .updates
        .preferences
        .expect("preferences are always Some");
    assert_eq!(kept.len(), 1);
    assert!(analysis.dropped.is_empty());
}

#[test]
fn test_structural_fault_still_returns_payload_error() {
    let payload = json!({
        "preferences": 5,
        "patterns": [],
        "workflows": [],
    });

    match validate_analysis_value(&payload).expect_err("a non-array section is structural") {
        ProfileError::Payload(message) => {
            assert_eq!(message, "preferences must be an array");
        }
        other => panic!("a section-shape fault is a Payload error, got {other:?}"),
    }
}

#[test]
fn test_null_top_level_member_is_structural_and_fallback_eligible() {
    // A null TOP-LEVEL member is the payload's shape, not an item's content:
    // there is no item to keep and no single field to drop, so the reply as a
    // whole is unusable and the other provider must be asked.
    let payload = json!({
        "preferences": null,
        "patterns": [],
        "workflows": [],
    });

    match validate_analysis_value(&payload).expect_err("a null member is structural") {
        ProfileError::Payload(message) => {
            assert_eq!(message, "Field 'preferences' is null or undefined");
        }
        other => panic!("a null member is a Payload error, got {other:?}"),
    }
}

#[test]
fn test_element_that_is_not_an_object_is_a_per_item_drop() {
    let valid = preference("Use tabs");
    for element in [json!(null), json!([])] {
        let payload = json!({
            "preferences": [element, valid],
            "patterns": [],
            "workflows": [],
        });

        let analysis = validate_analysis_value(&payload)
            .expect("element shape is per-item, section shape is structural");
        let kept = analysis
            .updates
            .preferences
            .expect("preferences are always Some");
        assert_eq!(kept.len(), 1, "the object sibling survives");
        assert_eq!(
            analysis.dropped,
            vec![DroppedItem {
                field: "preferences",
                rule: "not_object",
            }]
        );
    }
}

#[test]
fn test_render_clamps_a_600_char_learning_path() {
    let long = "x".repeat(600);
    let bounded = "t".repeat(TRAIT_MAX_CHARS);
    let data = ProfileData {
        learning_paths: Some(vec![
            json!({ "topic": long, "description": long }),
            json!({ "topic": bounded, "description": bounded }),
        ]),
        ..Default::default()
    };

    let body = render_profile_context(&data, 0, &caps()).expect("one section renders");
    assert!(
        body.contains(&"x".repeat(TRAIT_MAX_CHARS)),
        "the 500-char prefix survives"
    );
    assert!(
        !body.contains(&"x".repeat(TRAIT_MAX_CHARS + 1)),
        "no rendered string exceeds the ceiling"
    );
    assert!(
        body.contains(&bounded),
        "a 500-char string renders unchanged"
    );
}

#[test]
fn test_sanitize_never_deletes_a_short_description() {
    let data = ProfileData {
        patterns: vec![item("ab")],
        ..Default::default()
    };

    let sanitized = sanitize_profile_data(&data);
    assert_eq!(sanitized.patterns.len(), 1, "a short item is never deleted");
    assert_eq!(sanitized.patterns[0].description, "ab", "stored verbatim");
}

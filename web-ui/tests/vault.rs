//! The vault screen's pure layer (W8d): the two request specs and the outcome
//! classifier. Every case drives `web_ui::vault`.
#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::api::envelope::ApiError;
use web_ui::api_request::build_url;
use web_ui::vault::{
    VAULT_DISABLED_COPY, VaultOutcome, vault_detail_spec, vault_list_spec, vault_outcome,
};

const TAG: &str = "mem_project_c1c2c3d4e5f67890";

#[wasm_bindgen_test]
fn test_503_maps_to_the_encryption_disabled_arm() {
    // The 503 is the panel's own copy, never `ApiError`'s Display — that is
    // the difference the CDP case can see (`cannot be read` vs `server error
    // 503`). Mutant: folding 503 into `Failed`.
    let outcome = vault_outcome(ApiError::server(503, "vault unavailable"));
    match &outcome {
        VaultOutcome::EncryptionDisabled(copy) => {
            assert_eq!(*copy, VAULT_DISABLED_COPY);
            assert!(
                copy.contains("cannot be read"),
                "the arm renders the panel's own sentence: {copy}"
            );
            assert!(
                !copy.contains("server error"),
                "the arm never renders ApiError's Display: {copy}"
            );
        }
        other => panic!("a 503 must answer EncryptionDisabled, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_501_maps_to_the_unavailable_arm() {
    let outcome = vault_outcome(ApiError::server(
        501,
        "the endpoint is not available in this build",
    ));
    assert!(
        matches!(outcome, VaultOutcome::Unavailable(_)),
        "an unwired port is the documented degrade, got {outcome:?}"
    );
}

#[wasm_bindgen_test]
fn test_500_maps_to_failed() {
    let outcome = vault_outcome(ApiError::server(500, "internal server error"));
    match outcome {
        VaultOutcome::Failed(_) => {}
        other => panic!("a 500 is a real failure, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_404_maps_to_failed() {
    // A vault entry the store does not hold is a failure on this screen: the
    // panel resolves ids from its own list, so a miss is never a normal state.
    let outcome = vault_outcome(ApiError::server(404, "Vault entry not found"));
    match outcome {
        VaultOutcome::Failed(_) => {}
        other => panic!("a 404 is a failure, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_list_spec_carries_the_tag_and_the_limit() {
    let spec = vault_list_spec(TAG, 50, None);
    assert_eq!(spec.method, "GET");
    assert_eq!(spec.path, "/api/verbatim");
    assert_eq!(
        spec.query,
        vec![
            ("tag".to_string(), TAG.to_string()),
            ("limit".to_string(), "50".to_string()),
        ],
        "tag first, then limit — `build_url` preserves this order"
    );
    let url = build_url(&spec).expect("the list url builds");
    assert!(
        url.starts_with(&format!("/api/verbatim?tag={TAG}&limit=50")),
        "the query begins with the tag: {url}"
    );
}

#[wasm_bindgen_test]
fn test_list_spec_carries_both_cursor_keys_when_a_cursor_is_set() {
    let spec = vault_list_spec(
        TAG,
        200,
        Some((1_700_000_000_000, "ff".repeat(32).as_str())),
    );
    let keys: Vec<&str> = spec.query.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        keys,
        vec!["tag", "limit", "beforeCreatedAt", "beforeHash"],
        "a cursor is both halves or neither — the route refuses a half"
    );
    assert_eq!(spec.query[2].1, "1700000000000");
    assert_eq!(spec.query[3].1, "ff".repeat(32));
}

#[wasm_bindgen_test]
fn test_detail_spec_percent_encodes_the_hash_through_fill() {
    let spec = vault_detail_spec(TAG, "ab/cd ef");
    assert_eq!(spec.method, "GET");
    assert_eq!(
        spec.path, "/api/verbatim/ab%2Fcd%20ef",
        "the hash is one path segment, so `/` and a space are encoded"
    );
    assert_eq!(spec.query, vec![("tag".to_string(), TAG.to_string())]);

    let held = vault_detail_spec(TAG, &"ab".repeat(32));
    assert_eq!(held.path, format!("/api/verbatim/{}", "ab".repeat(32)));
}

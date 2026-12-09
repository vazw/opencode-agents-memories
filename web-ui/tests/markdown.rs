//! The markdown screen's pure layer (issue 184): the three transcribed wire
//! constants, the two request specs, the classifiers and the view helpers.
//! Every case drives `web_ui::markdown`; the panel's mount is the CDP lane's
//! job (see `scripts/test-wave6-cdp.cjs`).
#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::wasm_bindgen_test;
use web_ui::api::envelope::ApiError;
use web_ui::api_request::build_url;
use web_ui::core_screens::{TagInfo, TagsPage};
use web_ui::markdown::{
    CONFIRMATION_MISMATCH, Counts, MARKDOWN_BUSY, MARKDOWN_DISABLED_COPY, MARKDOWN_NOT_ENABLED,
    MarkdownReconcileDto, MarkdownStatusDto, ReindexArm, ReportView, ScreenView, applies_to,
    apply_reindex_failure, apply_status_counts, confirm_token, counts_line, markdown_reindex_spec,
    missing_preview, reconcile_line, reindex_arm, report_view, select_tag, status_view,
    tags_failure_copy,
};

const TAG: &str = "mem_project_c1c2c3d4e5f67890";
const OTHER_TAG: &str = "mem_project_bbbbbbbbbbbbbbbb";
const TOKEN: &str = "2:5f3c9a1b";

fn tag(name: &str) -> TagInfo {
    TagInfo {
        tag: name.to_string(),
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
    }
}

fn status(enabled: bool) -> MarkdownStatusDto {
    MarkdownStatusDto {
        enabled,
        path: Some("/home/agent/notes".to_string()),
        file_count: 12,
        indexed_count: 10,
        missing_count: 2,
        last_reconcile_at: Some(1765000000000),
        watcher_active: false,
    }
}

fn counts() -> Counts {
    Counts {
        path: Some("/home/agent/notes".to_string()),
        file_count: 12,
        indexed_count: 10,
        missing_count: 2,
        last_reconcile_at: None,
    }
}

fn report(token: Option<&str>, missing: &[&str]) -> ReportView {
    ReportView {
        scanned: 12,
        upserted: 0,
        unchanged: 10,
        deleted: 0,
        missing: missing.iter().map(|path| path.to_string()).collect(),
        errors: Vec::new(),
        token: token.map(str::to_string),
        finished_at: 1765000000000,
    }
}

fn ready(report: Option<ReportView>, failure: Option<ReindexArm>) -> ScreenView {
    ScreenView::Ready {
        counts: counts(),
        report,
        failure,
    }
}

#[wasm_bindgen_test]
fn test_status_view_disabled_renders_the_disabled_arm() {
    // Mutant: `enabled` ignored, the `Ok` arm always builds `Ready`.
    let view = status_view(Ok(status(false)));
    assert_eq!(
        view,
        ScreenView::Disabled,
        "enabled:false is the Disabled arm"
    );
}

#[wasm_bindgen_test]
fn test_a_report_that_landed_during_a_status_reread_survives_it() {
    // Mutant M1b: the merge keeps the report but writes `token: None`; mutant
    // M2: `if current.report.is_some() { return current }`, so the counts stay
    // 12. The fixture's counts differ from `counts()` (13 vs 12) or the second
    // assert could not see the refresh.
    let current = ready(Some(report(Some(TOKEN), &["a.md"])), None);
    let mut answer = status(true);
    answer.file_count = 13;
    let after = apply_status_counts(current, Ok(answer));
    match after {
        ScreenView::Ready { counts, report, .. } => {
            let report = report.expect("the report that landed mid-re-read survives");
            assert_eq!(
                report.token.as_deref(),
                Some(TOKEN),
                "the token travels with the surviving report"
            );
            assert_eq!(counts.file_count, 13, "the re-read's counts are applied");
        }
        other => panic!("a Ready slot stays Ready, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_a_status_reread_refreshes_counts_without_resurrecting_a_cleared_report() {
    // Guard row (green today). Mutant M6: `if current.report.is_none() { return
    // current }` skips the merge exactly when there is nothing to keep, so the
    // counts stay 12. The slot is `ready(None, None)` — the state after the
    // confirm flow clears the report and its token.
    let mut answer = status(true);
    answer.file_count = 13;
    let after = apply_status_counts(ready(None, None), Ok(answer));
    match after {
        ScreenView::Ready {
            counts,
            report,
            failure,
        } => {
            assert!(report.is_none(), "a cleared report is never minted back");
            assert!(failure.is_none(), "no failure is invented by a status read");
            assert_eq!(counts.file_count, 13, "the counts still refresh");
            assert_eq!(
                counts.last_reconcile_at,
                Some(1765000000000),
                "the stamp comes from the answer, not the slot"
            );
        }
        other => panic!("a Ready slot stays Ready, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_a_failed_check_answer_survives_the_status_reread() {
    // Mutant M3: the merge hardcodes `failure: None`, so a check that failed
    // during the re-read window is silently dropped.
    let current = ready(None, Some(ReindexArm::Failed("timeout".into())));
    let after = apply_status_counts(current, Ok(status(true)));
    match after {
        ScreenView::Ready { failure, .. } => assert_eq!(
            failure,
            Some(ReindexArm::Failed("timeout".into())),
            "the newest user-facing answer stays on screen"
        ),
        other => panic!("a Ready slot stays Ready, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_a_non_ready_status_answer_still_replaces_the_view() {
    // Guard row. Mutant M4: `return current` on every answer, which keeps a
    // Ready slot carrying a token under a dead status endpoint.
    let current = ready(Some(report(Some(TOKEN), &["a.md"])), None);
    let after = apply_status_counts(
        current,
        Err(ApiError::server(501, "GET /api/markdown/status")),
    );
    assert_eq!(
        after,
        ScreenView::Unavailable,
        "a 501 replaces the slot wholesale, so no token can survive it"
    );
}

#[wasm_bindgen_test]
fn test_select_tag_on_an_empty_project_roster_answers_none() {
    // Mutant: falls back to the user roster
    // (`page.project.first().or(page.user.first())`), so the panel would fetch
    // a user tag. The user roster is populated on purpose.
    let page = TagsPage {
        project: Vec::new(),
        user: vec![tag("fixture-user")],
        memory_tags: Vec::new(),
        memory_tag_total: 0,
    };
    assert_eq!(select_tag(&page), None, "an empty project roster is NoTags");
}

#[wasm_bindgen_test]
fn test_counts_line_names_files_indexed_and_missing() {
    // Mutant: indexed and missing swapped.
    assert_eq!(
        counts_line(&counts()),
        "12 notes on disk · 10 indexed rows · 2 missing"
    );
}

#[wasm_bindgen_test]
fn test_reconcile_line_none_reads_never_in_this_process() {
    // Mutant: raw millis rendered for a stamped run; `None` answers the
    // process-scoped sentence (ADR-0039: the stamp is in-memory only).
    assert_eq!(reconcile_line(None), "Last reconcile: never (this process)");
    let stamped = reconcile_line(Some(1765000000000));
    assert!(
        stamped.starts_with("Last reconcile: "),
        "the line keeps its label: {stamped}"
    );
    assert!(
        !stamped.contains("1765000000000"),
        "a stamp must be formatted, never raw millis: {stamped}"
    );
    assert_ne!(stamped, reconcile_line(None));
}

#[wasm_bindgen_test]
fn test_reindex_409_mismatch_is_the_stale_token_arm() {
    // Mutant: the mismatch message mapped to Busy or to Failed.
    let arm = reindex_arm(&ApiError::server(409, CONFIRMATION_MISMATCH));
    assert_eq!(arm, ReindexArm::StaleToken);
    assert_ne!(arm, ReindexArm::Busy);
    assert!(!matches!(arm, ReindexArm::Failed(_)));
}

#[wasm_bindgen_test]
fn test_reindex_409_busy_is_its_own_arm() {
    // Mutant: status-only match (`Server { status: 409, .. } => StaleToken`);
    // both 409s share one status, so only the message distinguishes them.
    let arm = reindex_arm(&ApiError::server(409, MARKDOWN_BUSY));
    assert_eq!(arm, ReindexArm::Busy);
    assert_ne!(arm, ReindexArm::StaleToken);
}

#[wasm_bindgen_test]
fn test_reindex_200_business_error_is_not_a_server_error() {
    // Mutant: `status >= 400 => Failed`, so the 200 business error falls
    // through to `Failed("server error 200: …")`.
    let arm = reindex_arm(&ApiError::server(200, MARKDOWN_NOT_ENABLED));
    assert_eq!(arm, ReindexArm::NotEnabled);
    assert!(!matches!(arm, ReindexArm::Failed(_)));
}

#[wasm_bindgen_test]
fn test_wire_copy_matches_the_server_constants() {
    // Transcribed from `crates/mem-web/src/api/ports.rs:519-523`; the wire
    // carries no error code, so these bytes are the classifier.
    assert_eq!(
        CONFIRMATION_MISMATCH,
        "confirmation does not match the current missing set"
    );
    assert_eq!(MARKDOWN_BUSY, "a markdown reconcile is already running");
    assert_eq!(MARKDOWN_NOT_ENABLED, "markdown backend is not enabled");
}

#[wasm_bindgen_test]
fn test_confirm_token_requires_both_a_token_and_a_missing_set() {
    // Mutant: `Some` whenever a token exists, or whenever `missing > 0`.
    assert_eq!(
        confirm_token(&ready(Some(report(Some(TOKEN), &[])), None)),
        None,
        "a token with nothing missing must not offer a delete"
    );
    assert_eq!(
        confirm_token(&ready(Some(report(None, &["a.md"])), None)),
        None,
        "a missing set without a token must not offer a delete"
    );
    assert_eq!(
        confirm_token(&ready(Some(report(Some(TOKEN), &["a.md", "b.md"])), None)),
        Some((2, TOKEN.to_string())),
        "both present is the one confirmable shape"
    );
}

#[wasm_bindgen_test]
fn test_report_view_carries_the_token_and_missing_set() {
    // Mutant: `confirmation` dropped from the projection (`token: None`), or
    // `missingOnDisk` not carried.
    let dto = MarkdownReconcileDto {
        scanned: 12,
        upserted: 0,
        unchanged: 10,
        deleted: 0,
        missing_on_disk: vec!["a.md".to_string(), "b.md".to_string()],
        errors: Vec::new(),
        confirmation: Some(TOKEN.to_string()),
        finished_at: 1765000000000,
    };
    let view = report_view(dto);
    assert_eq!(view.token.as_deref(), Some(TOKEN));
    assert_eq!(view.missing, vec!["a.md".to_string(), "b.md".to_string()]);
    assert_eq!(view.scanned, 12);
}

#[wasm_bindgen_test]
fn test_a_failed_reindex_drops_the_token() {
    // Mutant: the report kept after a failure (a stale token survives a 409).
    let view = ready(Some(report(Some(TOKEN), &["a.md"])), None);
    let after = apply_reindex_failure(view, ReindexArm::StaleToken);
    match after {
        ScreenView::Ready {
            report, failure, ..
        } => {
            assert!(report.is_none(), "a failure drops the report and its token");
            assert_eq!(failure, Some(ReindexArm::StaleToken));
        }
        other => panic!("the ready screen stays ready after a failure, got {other:?}"),
    }
}

#[wasm_bindgen_test]
fn test_missing_preview_caps_the_list_and_counts_the_rest() {
    // Mutant: cap with no remainder count.
    let paths: Vec<String> = (0..12).map(|i| format!("note-{i}.md")).collect();
    let (shown, remaining) = missing_preview(&paths, 10);
    assert_eq!(shown.len(), 10);
    assert_eq!(shown[0], "note-0.md");
    assert_eq!(remaining, 2);
    let (all, none) = missing_preview(&paths, 20);
    assert_eq!(all.len(), 12);
    assert_eq!(none, 0);
}

#[wasm_bindgen_test]
fn test_stale_answer_from_another_tag_is_dropped() {
    // Mutant: `!answer_tag.is_empty()` as the whole guard, so a slow answer
    // for another tag is applied to this one.
    assert!(!applies_to(OTHER_TAG, TAG));
    assert!(applies_to(TAG, TAG));
    assert!(!applies_to(TAG, ""));
}

#[wasm_bindgen_test]
fn test_reindex_spec_carries_the_token_in_the_body() {
    // Mutant: the token placed in the query string (the server ignores it, so
    // the pass silently deletes nothing).
    let spec = markdown_reindex_spec(TAG, Some(TOKEN));
    assert_eq!(spec.method, "POST");
    assert_eq!(spec.path, "/api/markdown/reindex");
    assert_eq!(spec.query, vec![("tag".to_string(), TAG.to_string())]);
    let body = spec.body.as_ref().expect("a confirm pass carries a body");
    assert_eq!(*body, serde_json::json!({ "confirm": TOKEN }));
    let url = build_url(&spec).expect("the spec builds a URL");
    assert!(
        !url.contains("confirm="),
        "the token never travels in the URL: {url}"
    );
    assert!(
        url.contains("?tag="),
        "the tag is first in the query: {url}"
    );
}

#[wasm_bindgen_test]
fn test_report_only_spec_sends_no_body() {
    // Mutant: `body: Some(json!({"confirm": ""}))`. A report-only POST must
    // send nothing: the server's `delete_allowed` is false by construction.
    let spec = markdown_reindex_spec(TAG, None);
    assert_eq!(spec.method, "POST");
    assert_eq!(spec.body, None, "report-only sends no body");
    assert_eq!(
        spec.query.first(),
        Some(&("tag".to_string(), TAG.to_string())),
        "the tag is the first (and only) query pair"
    );
}

#[wasm_bindgen_test]
fn test_disabled_copy_names_the_config_keys() {
    // Mutant: copy that says "error" with no remedy, or one that drops the
    // plaintext fact (the folder is not covered by databaseEncryptionEnabled).
    assert!(
        MARKDOWN_DISABLED_COPY.contains("memoryBackend"),
        "the refusal names the config key: {MARKDOWN_DISABLED_COPY}"
    );
    assert!(
        MARKDOWN_DISABLED_COPY.contains("markdownPath"),
        "the refusal names the path key: {MARKDOWN_DISABLED_COPY}"
    );
    assert!(
        MARKDOWN_DISABLED_COPY.contains("plain text"),
        "the refusal states the folder is plaintext: {MARKDOWN_DISABLED_COPY}"
    );
}

#[wasm_bindgen_test]
fn test_tags_failure_names_the_roster_not_the_folder() {
    // Mutant: the `/api/tags` failure is classified by `status_view`, so a 501
    // on the roster renders the markdown backend's "not wired" sentence — a
    // claim about the wrong endpoint.
    let copy = tags_failure_copy(&ApiError::server(501, "GET /api/tags"));
    assert!(
        copy.contains("tag roster"),
        "the roster failure names the roster: {copy}"
    );
    assert!(
        !copy.contains("not wired in this build"),
        "the roster failure does not borrow the status endpoint's sentence: {copy}"
    );
}

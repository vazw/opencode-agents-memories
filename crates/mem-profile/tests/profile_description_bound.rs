//! Issue 179 — the profile description bound, store side (Fix A).
//!
//! Every test drives `ProfileStore::create_profile` / `merge_profile_data` +
//! `update_profile` and reads the row back through `get_active_profile`, so
//! the assertion is about bytes the store actually persisted, never about a
//! returned value. Bounds are characters, never bytes: the multi-byte fixtures
//! make a `&description[..500]` byte slice panic (600 × `字`) or silently
//! return 168 characters (fixture B, 568 chars / 900 bytes).
//!
//! Tests:
//! - `test_create_profile_never_persists_an_over_bound_description` (row 1)
//! - `test_a_multibyte_description_is_clamped_by_characters_not_bytes` (row 2)
//! - `test_update_profile_never_persists_an_over_bound_description` (row 3)
//! - `test_a_below_floor_description_is_persisted_verbatim` (row 4)
//! - `test_a_bounded_profile_round_trips_byte_identical` (row 5, guard)

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mem_profile::learning_lock::{LearningLock, LearningLockOptions};
use mem_profile::learning_service::{
    AnalysisContext, AnalysisError, AnalysisGateway, LearningOutcome, LearningRound, ProfileWriter,
    PromptLedger,
};
use mem_profile::profile_store::{
    Profile, ProfileConfig, ProfileData, ProfileItem, ProfileStore, ProfileUpdates,
};
use mem_profile::prompt::UserPrompt;
use mem_profile::validation::{TRAIT_MAX_CHARS, TRAIT_MIN_CHARS};
use mem_store::db::BoxFuture;

const USER: &str = "bound@example.com";

fn make_store(dir: &std::path::Path) -> ProfileStore {
    ProfileStore::new(
        dir.to_path_buf(),
        common::store_config(dir.to_path_buf()),
        ProfileConfig::default(),
    )
}

fn item(description: String) -> ProfileItem {
    ProfileItem {
        description,
        ..Default::default()
    }
}

/// The persisted row, parsed — never a value the store handed back directly.
async fn stored(store: &ProfileStore) -> ProfileData {
    let profile = store
        .get_active_profile(USER)
        .await
        .expect("read the active profile")
        .expect("an active profile row exists");
    serde_json::from_str(&profile.profile_data).expect("the stored row parses")
}

fn head(text: &str) -> String {
    text.chars().take(TRAIT_MAX_CHARS).collect()
}

#[tokio::test]
async fn test_create_profile_never_persists_an_over_bound_description() {
    let dir = common::temp_dir("pd-bound");
    let store = make_store(&dir);

    let preference = "x".repeat(TRAIT_MAX_CHARS + 1);
    let pattern = "x".repeat(TRAIT_MAX_CHARS + 1);
    let data = ProfileData {
        preferences: vec![item(preference.clone())],
        patterns: vec![item(pattern.clone())],
        workflows: Vec::new(),
        learning_paths: None,
    };

    store
        .create_profile(USER, "Bound", "bound", USER, &data, 0)
        .await
        .expect("create the profile");

    let stored = stored(&store).await;
    assert_eq!(
        stored.preferences[0].description.chars().count(),
        TRAIT_MAX_CHARS,
        "a preference over the bound is stored clamped"
    );
    assert_eq!(
        stored.patterns[0].description.chars().count(),
        TRAIT_MAX_CHARS,
        "a pattern over the bound is stored clamped too (not a preferences-only clamp)"
    );
    assert_eq!(
        stored.preferences[0].description,
        head(&preference),
        "the FIRST {TRAIT_MAX_CHARS} characters survive"
    );
    assert_eq!(
        stored.patterns[0].description,
        head(&pattern),
        "the FIRST {TRAIT_MAX_CHARS} characters survive in patterns"
    );

    common::cleanup_temp_dir(&dir);
}

#[tokio::test]
async fn test_a_multibyte_description_is_clamped_by_characters_not_bytes() {
    let dir = common::temp_dir("pd-bound-multibyte");
    let store = make_store(&dir);

    // (A) 600 × 字 = 1800 bytes: a byte slice at 500 splits a character and
    // panics (`byte index 500 is not a char boundary`).
    let fixture_a = "字".repeat(600);
    // (B) 166 × 字 + "ab" + 400 × x = 568 chars / 900 bytes: byte 500 IS a
    // character boundary, so a byte slice returns 168 characters without
    // panicking — only the char count catches it.
    let fixture_b = format!("{}{}{}", "字".repeat(166), "ab", "x".repeat(400));
    assert_eq!(fixture_b.chars().count(), 568, "fixture B is 568 chars");
    assert_eq!(fixture_b.len(), 900, "fixture B is 900 bytes");

    let data = ProfileData {
        preferences: vec![item(fixture_a.clone())],
        patterns: vec![item(fixture_b.clone())],
        workflows: Vec::new(),
        learning_paths: None,
    };

    store
        .create_profile(USER, "Bound", "bound", USER, &data, 0)
        .await
        .expect("create the profile");

    let stored = stored(&store).await;
    for (section, original, value) in [
        (
            "preferences",
            &fixture_a,
            &stored.preferences[0].description,
        ),
        ("patterns", &fixture_b, &stored.patterns[0].description),
    ] {
        assert_eq!(
            value.chars().count(),
            TRAIT_MAX_CHARS,
            "{section}: a multi-byte description is clamped by characters"
        );
        assert_eq!(
            value,
            &head(original),
            "{section}: the first {TRAIT_MAX_CHARS} characters survive"
        );
    }

    common::cleanup_temp_dir(&dir);
}

#[tokio::test]
async fn test_update_profile_never_persists_an_over_bound_description() {
    let dir = common::temp_dir("pd-bound-update");
    let store = make_store(&dir);

    let id = store
        .create_profile(USER, "Bound", "bound", USER, &ProfileData::default(), 0)
        .await
        .expect("create the profile");

    // `explicit` makes the observation land immediately instead of sitting in
    // the cold-start buffer.
    let mut incoming = item("x".repeat(TRAIT_MAX_CHARS + 1));
    incoming.category = Some("explicit".to_string());
    let updates = ProfileUpdates {
        workflows: Some(vec![incoming]),
        ..Default::default()
    };

    let existing = stored(&store).await;
    let merged = store
        .merge_profile_data(&existing, &updates, None, Some(&id))
        .await
        .expect("merge the observation");
    assert_eq!(
        merged.workflows.len(),
        1,
        "the merged workflow reached the update path"
    );
    assert_eq!(
        merged.workflows[0].description.chars().count(),
        TRAIT_MAX_CHARS + 1,
        "the merge is not the clamp site (Fix A lives at `clean_data`)"
    );

    let updated = store
        .update_profile(&id, &merged, 0, "bound test")
        .await
        .expect("update the profile");
    assert!(updated, "the update lands");

    let stored = stored(&store).await;
    assert_eq!(
        stored.workflows[0].description.chars().count(),
        TRAIT_MAX_CHARS,
        "the update path persists a clamped description"
    );

    common::cleanup_temp_dir(&dir);
}

#[tokio::test]
async fn test_a_below_floor_description_is_persisted_verbatim() {
    let dir = common::temp_dir("pd-bound-floor");
    let store = make_store(&dir);

    let data = ProfileData {
        preferences: vec![item("keep me".to_string())],
        patterns: vec![item("ab".to_string())],
        workflows: vec![item("keep the workflow".to_string())],
        learning_paths: None,
    };

    store
        .create_profile(USER, "Bound", "bound", USER, &data, 0)
        .await
        .expect("create the profile");

    let stored = stored(&store).await;
    assert_eq!(
        stored.patterns.len(),
        1,
        "a below-floor description is persisted, never dropped: {:?}",
        stored.patterns
    );
    assert_eq!(
        stored.patterns[0].description, "ab",
        "a below-floor description is written and read back byte-identical"
    );
    assert_eq!(
        stored.preferences[0].description, "keep me",
        "the other sections are untouched"
    );
    assert_eq!(
        stored.workflows[0].description, "keep the workflow",
        "the other sections are untouched"
    );
    assert!(
        "ab".chars().count() < TRAIT_MIN_CHARS,
        "the fixture sits below the floor"
    );

    common::cleanup_temp_dir(&dir);
}

#[tokio::test]
async fn test_a_bounded_profile_round_trips_byte_identical() {
    let dir = common::temp_dir("pd-bound-guard");
    let store = make_store(&dir);

    let mut extra = BTreeMap::new();
    extra.insert(
        "futureField".to_string(),
        serde_json::json!({"kept": true, "count": 2}),
    );
    let workflow = ProfileItem {
        description: "y".repeat(TRAIT_MAX_CHARS - 1),
        category: Some("release".to_string()),
        steps: Some(vec!["cut".to_string(), "stage".to_string()]),
        centroid: Some(vec![0.25, 0.5]),
        extra,
        ..Default::default()
    };
    let data = ProfileData {
        preferences: vec![item("p".repeat(TRAIT_MAX_CHARS))],
        patterns: vec![item("abc".to_string())],
        workflows: vec![workflow],
        learning_paths: Some(vec![serde_json::json!({
            "description": "a learning path",
            "steps": ["one", "two"]
        })]),
    };
    let before = serde_json::to_value(&data).expect("serialize the fixture");

    let id = store
        .create_profile(USER, "Bound", "bound", USER, &data, 0)
        .await
        .expect("create the profile");

    let after_create = stored(&store).await;
    assert_eq!(
        serde_json::to_value(&after_create).expect("serialize the stored row"),
        before,
        "the first write cycle preserves every bounded field"
    );

    // A second write cycle through the merge + update path. `ProfileUpdates`
    // with no section means `merge_profile_data` clones the base untouched
    // (no category goes through `merge_items`, so no decay migration runs).
    let merged = store
        .merge_profile_data(&after_create, &ProfileUpdates::default(), None, Some(&id))
        .await
        .expect("merge an empty update");
    assert!(
        store
            .update_profile(&id, &merged, 0, "guard")
            .await
            .expect("update the profile")
    );

    let after_update = stored(&store).await;
    assert_eq!(
        serde_json::to_value(&after_update).expect("serialize the stored row"),
        before,
        "the second write cycle preserves every bounded field byte-identically"
    );

    common::cleanup_temp_dir(&dir);
}

// ---------------------------------------------------------------------------
// Row 6 — the merge base the round hands `merge_profile_data` (Step 2a/2b)
// ---------------------------------------------------------------------------

struct OnePrompt;

impl PromptLedger for OnePrompt {
    fn count_unanalyzed(
        &self,
        _user_id: &str,
    ) -> BoxFuture<'_, Result<i64, mem_profile::ProfileError>> {
        Box::pin(async { Ok(1) })
    }

    fn get_prompts_for_learning(
        &self,
        _limit: i64,
        _user_id: &str,
    ) -> BoxFuture<'_, Result<Vec<UserPrompt>, mem_profile::ProfileError>> {
        Box::pin(async {
            Ok(vec![UserPrompt {
                id: "prompt-0".to_string(),
                session_id: "session-1".to_string(),
                message_id: "msg-0".to_string(),
                project_path: Some("/workspace".to_string()),
                content: "please fix the parser".to_string(),
                created_at: 1,
                captured: false,
                user_learning_captured: false,
                linked_memory_id: None,
                capture_attempts: 0,
                provider_id: None,
                model_id: None,
            }])
        })
    }

    fn mark_many(&self, _ids: Vec<String>) -> BoxFuture<'_, Result<(), mem_profile::ProfileError>> {
        Box::pin(async { Ok(()) })
    }

    fn distinct_user_ids_for_learning(
        &self,
    ) -> BoxFuture<'_, Result<Vec<String>, mem_profile::ProfileError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

struct RecordingWriter {
    row: Profile,
    merge_bases: Mutex<Vec<ProfileData>>,
}

impl ProfileWriter for RecordingWriter {
    fn get_active_profile<'a>(
        &'a self,
        _user_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<Profile>, mem_profile::ProfileError>> {
        let row = Some(self.row.clone());
        Box::pin(async move { Ok(row) })
    }

    fn merge_profile_data<'a>(
        &'a self,
        existing: &'a ProfileData,
        _updates: &'a ProfileUpdates,
        _profile_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ProfileData, mem_profile::ProfileError>> {
        self.merge_bases
            .lock()
            .expect("merge-base lock")
            .push(existing.clone());
        let merged = existing.clone();
        Box::pin(async move { Ok(merged) })
    }

    fn update_profile<'a>(
        &'a self,
        _profile_id: &'a str,
        _data: &'a ProfileData,
        _prompts_analyzed: i64,
        _change_summary: &'a str,
    ) -> BoxFuture<'a, Result<bool, mem_profile::ProfileError>> {
        Box::pin(async { Ok(true) })
    }

    fn create_profile<'a>(
        &'a self,
        _user_id: &'a str,
        _display_name: &'a str,
        _user_name: &'a str,
        _user_email: &'a str,
        _data: &'a ProfileData,
        _prompts_analyzed: i64,
    ) -> BoxFuture<'a, Result<String, mem_profile::ProfileError>> {
        Box::pin(async { Ok("profile-created".to_string()) })
    }
}

struct EmptyGateway;

impl AnalysisGateway for EmptyGateway {
    fn native_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        Box::pin(async { Ok(r#"{"preferences":[],"patterns":[],"workflows":[]}"#.to_string()) })
    }

    fn external_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        Box::pin(async { Ok(r#"{"preferences":[],"patterns":[],"workflows":[]}"#.to_string()) })
    }

    fn external_configured(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn test_the_round_hands_the_merge_base_a_bounded_profile() {
    let dir = common::temp_dir("pd-bound-merge-base");
    let row_data = ProfileData {
        preferences: vec![item("x".repeat(TRAIT_MAX_CHARS + 9))],
        ..Default::default()
    };
    let writer = Arc::new(RecordingWriter {
        row: Profile {
            id: "profile-1".to_string(),
            user_id: USER.to_string(),
            display_name: "Bound".to_string(),
            user_name: "bound".to_string(),
            user_email: USER.to_string(),
            profile_data: serde_json::to_string(&row_data).expect("serialize the stored row"),
            version: 1,
            created_at: 1,
            last_analyzed_at: 1,
            total_prompts_analyzed: 0,
            is_active: true,
        },
        merge_bases: Mutex::new(Vec::new()),
    });
    let lock = Arc::new(LearningLock::new(LearningLockOptions::new(
        dir.clone(),
        common::store_config(dir.clone()),
    )));
    let round = LearningRound::new(
        Arc::new(OnePrompt),
        writer.clone(),
        Arc::new(EmptyGateway),
        lock,
        Arc::new(|| true),
        1,
    );

    let outcome = round.run(0, USER).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 0,
            dropped: 0,
        }
    );

    let bases = writer.merge_bases.lock().expect("merge-base lock");
    assert_eq!(bases.len(), 1, "one merge for the round");
    assert_eq!(
        bases[0].preferences[0].description.chars().count(),
        TRAIT_MAX_CHARS,
        "the round hands `merge_profile_data` a bounded profile, not the raw row"
    );

    common::cleanup_temp_dir(&dir);
}

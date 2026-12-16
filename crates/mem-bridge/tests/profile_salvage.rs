//! Issue 179 W1 — the round half of the analysis salve.
//!
//! `validate_analysis_value` refuses one offending item, never the batch, so
//! the round must (a) keep the survivors and mark the batch even when nothing
//! survived, (b) report what it refused through one content-free event,
//! (c) append ` · N skipped` to the update-path changelog summary, and
//! (d) leave a dropped proposal a merge no-op, never a deletion.
//!
//! Tests:
//! - `test_round_salvages_the_measured_native_reply_and_marks`
//! - `test_dropped_proposal_preserves_the_stored_item_content_and_count`
//! - `test_learning_items_dropped_event_carries_fields_only`
//! - `test_learning_items_dropped_event_names_the_newest_session`
//! - `test_changelog_gets_one_skipped_suffix`
//! - `test_zero_dropped_emits_no_event`
//! - `test_completed_outcome_reports_valid_and_dropped_item_counts`
//! - `test_completed_outcome_reports_accepted_when_nothing_dropped`
//! - `test_completed_outcome_counts_come_from_the_fallback_reply`

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mem_profile::ProfileError;
use mem_profile::learning_lock::{LearningLock, LearningLockOptions};
use mem_profile::learning_service::{
    AnalysisContext, AnalysisError, AnalysisGateway, LearningOutcome, LearningRound,
    ProfileWriterAdapter, PromptLedgerAdapter, RoundEventSink,
};
use mem_profile::profile_store::{ProfileConfig, ProfileData, ProfileItem, ProfileStore};
use mem_profile::prompt::UserPromptManager;
use mem_store::db::BoxFuture;
use mem_store::db::Value;

/// The captured native reply, byte-for-byte (no trailing newline): every
/// preference omits `confidence`/`evidence`, so each one is refused alone.
const MEASURED_INCOMPLETE_REPLY: &str = r#"{
  "preferences": [
    {
      "category": "workflow",
      "description": "Iterates a Rust memory-profile plan through numbered blueprint revisions with AWAITING-APPROVAL status, body hashes, and gated re-review before implementation."
    },
    {
      "category": "architecture_review",
      "description": "Requests meticulous verification of blueprint claims against exact source anchors at a fixed git commit, including mutant predictions and compile-only RED tests."
    },
    {
      "category": "git_workflow",
      "description": "Anchors all verification to commit 74e1a64 using git show and git grep, while avoiding reliance on the dirty live checkout."
    },
    {
      "category": "system_administration",
      "description": "Imposes strict filesystem and process safety constraints: scratch only under .tmp, never /tmp, no rm -rf, and no touching home, config, live logs, or engine pid."
    },
    {
      "category": "agent_orchestration",
      "description": "Uses a read-only Plan Gate subagent with explicit owner decisions and repeated re-review cycles across blueprint revisions."
    },
    {
      "category": "communication",
      "description": "Prefers terse structured responses with exact labels such as BLUEPRINT, STAMP, and one-line item responses."
    },
    {
      "category": "configuration_management",
      "description": "Tracks precise configuration and code anchors and requires corrections when anchors or line numbers are stale."
    },
    {
      "category": "second_brain",
      "description": "Maintains durable planning artifacts such as blueprints and issue files with explicit FILE PLAN edits."
    }
  ],
  "patterns": [
    {
      "category": "rust_cli_tools",
      "description": "Works in the Rust mem-profile crate with tests, mutants, and source-anchor verification."
    },
    {
      "category": "file_editing",
      "description": "Creates successive blueprint files and scratch copies while keeping prior revisions untouched."
    },
    {
      "category": "documentation",
      "description": "Produces highly detailed technical blueprints and issue-file amendments with numbered fixes."
    },
    {
      "category": "project_management",
      "description": "Runs a gated Plan Gate workflow with rejected revisions, owner decisions, and explicit approval states."
    },
    {
      "category": "context_switching",
      "description": "Moves rapidly among blueprint revisions r4-r10 while carrying forward verified anchors and constraints."
    },
    {
      "category": "interaction",
      "description": "Uses strict gate reply formats and requires read-only verification without edits or cargo runs."
    },
    {
      "category": "data_generation",
      "description": "Designs tests and mutant kills with predicted assertion values and records AssertionError evidence."
    },
    {
      "category": "agent_orchestration",
      "description": "Delegates read-only plan gate reviews to subagent sessions."
    },
    {
      "category": "git_workflow",
      "description": "Uses commit-pinned inspection commands to validate technical claims."
    },
    {
      "category": "system_administration",
      "description": "Enforces scratch-only and no-destructive-command constraints during reviews."
    }
  ],
  "workflows": []
}"#;

/// A schema-valid reply: one fully specified preference, nothing else.
const VALID_REPLY: &str = r#"{"preferences":[{"category":"style","description":"Prefers concise answers","confidence":0.5,"evidence":["please keep it short"]}],"patterns":[],"workflows":[]}"#;

const USER: &str = "salve-user@example.com";

/// Answers every native/external call from a script and counts them.
struct ScriptedGateway {
    native: String,
    external: String,
    native_calls: AtomicUsize,
    external_calls: AtomicUsize,
}

impl ScriptedGateway {
    fn new(native: &str, external: &str) -> Self {
        Self {
            native: native.to_string(),
            external: external.to_string(),
            native_calls: AtomicUsize::new(0),
            external_calls: AtomicUsize::new(0),
        }
    }

    fn native_calls(&self) -> usize {
        self.native_calls.load(Ordering::Acquire)
    }

    fn external_calls(&self) -> usize {
        self.external_calls.load(Ordering::Acquire)
    }
}

impl AnalysisGateway for ScriptedGateway {
    fn native_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        self.native_calls.fetch_add(1, Ordering::AcqRel);
        let reply = self.native.clone();
        Box::pin(async move { Ok(reply) })
    }

    fn external_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        self.external_calls.fetch_add(1, Ordering::AcqRel);
        let reply = self.external.clone();
        Box::pin(async move { Ok(reply) })
    }
}

/// Records every event the round emits.
#[derive(Default)]
struct SpySink {
    events: Mutex<Vec<(String, String)>>,
}

impl SpySink {
    fn count(&self, name: &str) -> usize {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .filter(|(event, _)| event == name)
            .count()
    }

    /// The parsed detail of the FIRST event with this name, if any.
    fn detail(&self, name: &str) -> Option<serde_json::Value> {
        let events = self.events.lock().expect("events lock");
        let (_, detail) = events.iter().find(|(event, _)| event == name)?;
        Some(serde_json::from_str(detail).expect("the sink stores JSON"))
    }
}

impl RoundEventSink for SpySink {
    fn emit(&self, event: &str, detail: serde_json::Value) {
        self.events
            .lock()
            .expect("events lock")
            .push((event.to_string(), detail.to_string()));
    }
}

struct Harness {
    dir: common::TestDir,
    store: Arc<ProfileStore>,
    prompts: Arc<UserPromptManager>,
    gateway: Arc<ScriptedGateway>,
    sink: Arc<SpySink>,
}

impl Harness {
    async fn new(prefix: &str, native: &str, external: &str) -> Self {
        let dir = common::TestDir::new(prefix);
        let store = Arc::new(ProfileStore::new(
            dir.path().to_path_buf(),
            common::store_config(dir.path().to_path_buf()),
            ProfileConfig::default(),
        ));
        let prompts = Arc::new(UserPromptManager::new(
            dir.path().to_path_buf(),
            common::store_config(dir.path().to_path_buf()),
            3,
        ));
        Self {
            dir,
            store,
            prompts,
            gateway: Arc::new(ScriptedGateway::new(native, external)),
            sink: Arc::new(SpySink::default()),
        }
    }

    async fn save_prompt(&self, session_id: &str, message_id: &str, content: &str) -> String {
        self.prompts
            .save_prompt(session_id, message_id, "/workspace", content, Some(USER))
            .await
            .expect("save one pending prompt")
    }

    async fn seed_profile(&self, data: &ProfileData) {
        self.store
            .create_profile(USER, "Probe", "probe", USER, data, 0)
            .await
            .expect("seed the active profile");
    }

    async fn run(&self, threshold: i64) -> Result<LearningOutcome, ProfileError> {
        let lock = Arc::new(LearningLock::new(LearningLockOptions::new(
            self.dir.path().to_path_buf(),
            common::store_config(self.dir.path().to_path_buf()),
        )));
        let round = LearningRound::new(
            Arc::new(PromptLedgerAdapter::new(self.prompts.clone())),
            Arc::new(ProfileWriterAdapter::new(self.store.clone())),
            self.gateway.clone(),
            lock,
            Arc::new(|| true),
            threshold,
        )
        .with_event_sink(self.sink.clone());
        round.run(0, USER).await
    }

    /// Read the active profile back through the real store.
    async fn load_profile(&self) -> ProfileData {
        let profile = self
            .store
            .get_active_profile(USER)
            .await
            .expect("read the active profile")
            .expect("an active profile row exists");
        serde_json::from_str(&profile.profile_data).expect("the stored row parses")
    }
}

/// Test-local copy of `user_prompt_identity_round.rs::pin_created_at`
/// (separate test crates cannot share it).
async fn pin_created_at(manager: &UserPromptManager, prompt_id: &str, created_at: i64) {
    let db = manager.ready().await.expect("ready applies v5");
    db.execute(
        "UPDATE user_prompts SET created_at = ? WHERE id = ?",
        vec![
            Value::Integer(created_at),
            Value::Text(prompt_id.to_string()),
        ],
    )
    .await
    .expect("pin created_at");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_round_salvages_the_measured_native_reply_and_marks() {
    assert_eq!(
        MEASURED_INCOMPLETE_REPLY.len(),
        3329,
        "the measured native reply is pinned byte-for-byte"
    );
    let harness = Harness::new("salve-measured", MEASURED_INCOMPLETE_REPLY, VALID_REPLY).await;
    for index in 0..10 {
        harness
            .save_prompt(
                &format!("session-{index}"),
                &format!("message-{index}"),
                &format!("Request number {index}"),
            )
            .await;
    }

    let outcome = harness
        .run(10)
        .await
        .expect("a salvaged reply is a successful round");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 10,
            accepted: 10,
            dropped: 8,
        }
    );
    assert_eq!(harness.gateway.native_calls(), 1);
    assert_eq!(
        harness.gateway.external_calls(),
        0,
        "a salvaged native reply needs no external fallback"
    );
    assert_eq!(
        harness
            .prompts
            .count_unanalyzed_for_user_learning(USER)
            .await
            .expect("count the unanalyzed prompts"),
        0,
        "the batch is marked even though every preference was refused"
    );

    let detail = harness
        .sink
        .detail("profile.learning_items_dropped")
        .expect("the salve is observable");
    assert_eq!(
        detail["accepted"], 10,
        "the ten valid pattern items survive; only the eight preferences drop"
    );
    let dropped = detail["dropped"].as_array().expect("dropped is an array");
    assert_eq!(dropped.len(), 8, "one entry per refused preference");
    assert!(
        dropped
            .iter()
            .all(|entry| entry["field"] == "preferences.confidence"
                && entry["rule"] == "out_of_range"),
        "the measured reply fails on the missing confidence, one item at a time"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_dropped_proposal_preserves_the_stored_item_content_and_count() {
    let native = r#"{"preferences":[{"category":"style","description":"x","confidence":0.5,"evidence":["e"]}],"patterns":[{"category":"explicit","description":"Runs the tests before committing"}],"workflows":[]}"#;
    let harness = Harness::new("salve-no-deletion", native, native).await;
    harness
        .seed_profile(&ProfileData {
            preferences: vec![ProfileItem {
                description: "Use tabs".to_string(),
                category: Some("style".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        })
        .await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 1,
        }
    );

    let stored = harness.load_profile().await;
    assert_eq!(
        stored.preferences.len(),
        1,
        "a dropped proposal is a merge no-op, never a deletion"
    );
    assert_eq!(
        stored.preferences[0].description, "Use tabs",
        "the stored description is untouched"
    );
    assert_eq!(
        stored.preferences[0].category.as_deref(),
        Some("style"),
        "the stored category is untouched"
    );
    assert_eq!(stored.patterns.len(), 1, "the valid sibling is merged");
    assert_eq!(
        stored.patterns[0].description, "Runs the tests before committing",
        "the valid sibling's content is stored"
    );

    let detail = harness
        .sink
        .detail("profile.learning_items_dropped")
        .expect("the refused proposal is reported");
    assert!(
        detail["dropped"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty()),
        "the event carries the refused item"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_learning_items_dropped_event_carries_fields_only() {
    let native = r#"{"preferences":[{"category":"MODEL-CATEGORY-LEAK","description":"MODEL-TEXT-LEAK","confidence":2.0,"evidence":["MODEL-EVIDENCE-LEAK"]}],"patterns":[],"workflows":[]}"#;
    let harness = Harness::new("salve-event-shape", native, native).await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 0,
            dropped: 1,
        }
    );

    let detail = harness
        .sink
        .detail("profile.learning_items_dropped")
        .expect("the round reports the refused item");
    assert!(detail.get("accepted").is_some(), "`accepted` is named");
    let dropped = detail["dropped"].as_array().expect("dropped is an array");
    assert_eq!(dropped.len(), 1);
    let entry = dropped[0].as_object().expect("each entry is an object");
    let mut keys: Vec<&str> = entry.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["field", "rule"],
        "an entry carries exactly the field and the rule"
    );
    assert_eq!(entry["field"], "preferences.confidence");
    assert_eq!(entry["rule"], "out_of_range");

    let serialized = detail.to_string();
    for leaked in [
        "MODEL-CATEGORY-LEAK",
        "MODEL-TEXT-LEAK",
        "MODEL-EVIDENCE-LEAK",
    ] {
        assert!(
            !serialized.contains(leaked),
            "the event never carries model text: {leaked}"
        );
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_learning_items_dropped_event_names_the_newest_session() {
    let native = r#"{"preferences":[{"category":"style","description":"x","confidence":0.5,"evidence":["e"]}],"patterns":[],"workflows":[]}"#;
    let harness = Harness::new("salve-newest-session", native, native).await;
    // Saved FIRST, pinned NEWER: the order the round sees must come from
    // `created_at`, not from the save order (there is no capture-time tiebreak).
    let first_saved = harness
        .save_prompt("session-b", "message-b", "first saved")
        .await;
    let second_saved = harness
        .save_prompt("session-a", "message-a", "second saved")
        .await;
    pin_created_at(&harness.prompts, &first_saved, 2_000).await;
    pin_created_at(&harness.prompts, &second_saved, 1_000).await;

    let outcome = harness.run(2).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 2,
            accepted: 0,
            dropped: 1,
        }
    );

    let detail = harness
        .sink
        .detail("profile.learning_items_dropped")
        .expect("the round reports the refused item");
    assert_eq!(
        detail["session_id"], "session-b",
        "the newest SELECTED prompt's session wins, not the oldest and not save order"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_changelog_gets_one_skipped_suffix() {
    let dropped_reply = r#"{"preferences":[{"category":"style","description":"x","confidence":0.5,"evidence":["e"]},{"category":"style","description":"Prefers concise answers","confidence":0.5,"evidence":["e"]}],"patterns":[],"workflows":[]}"#;
    let harness = Harness::new("salve-suffix", dropped_reply, dropped_reply).await;
    harness.seed_profile(&ProfileData::default()).await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 1,
        }
    );

    let profile = harness
        .store
        .get_active_profile(USER)
        .await
        .expect("read the active profile")
        .expect("the seeded profile exists");
    let changelogs = harness
        .store
        .get_profile_changelogs(&profile.id, 5)
        .await
        .expect("read the changelog");
    assert!(
        changelogs[0].change_summary.ends_with(" · 1 skipped"),
        "the newest changelog row carries the suffix, got {:?}",
        changelogs[0].change_summary
    );

    // A clean round carries no suffix (and no ` · 0 skipped`).
    let clean = Harness::new("salve-suffix-clean", VALID_REPLY, VALID_REPLY).await;
    clean.seed_profile(&ProfileData::default()).await;
    clean
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;
    let outcome = clean.run(1).await.expect("the clean round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 0,
        }
    );
    let profile = clean
        .store
        .get_active_profile(USER)
        .await
        .expect("read the active profile")
        .expect("the seeded profile exists");
    let changelogs = clean
        .store
        .get_profile_changelogs(&profile.id, 5)
        .await
        .expect("read the changelog");
    assert!(
        !changelogs[0].change_summary.contains("skipped"),
        "a zero-drop round adds no suffix, got {:?}",
        changelogs[0].change_summary
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_zero_dropped_emits_no_event() {
    let harness = Harness::new("salve-zero-drop", VALID_REPLY, VALID_REPLY).await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 0,
        }
    );
    assert_eq!(
        harness.sink.count("profile.learning_items_dropped"),
        0,
        "a fully accepted reply emits no drop event"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_completed_outcome_reports_valid_and_dropped_item_counts() {
    let mixed_reply = r#"{"preferences":[{"category":"style","description":"Prefers concise answers","confidence":0.5,"evidence":["please keep it short"]},{"category":"style","description":"Keeps replies short","confidence":2.0,"evidence":["please keep it short"]}],"patterns":[],"workflows":[]}"#;
    let harness = Harness::new("salve-mixed-counts", mixed_reply, mixed_reply).await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 1,
        },
        "one valid preference is accepted and the out-of-range one dropped"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_completed_outcome_reports_accepted_when_nothing_dropped() {
    let harness = Harness::new("salve-clean-counts", VALID_REPLY, VALID_REPLY).await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the round completes");
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 0,
        },
        "a clean round still reports its accepted item count"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_completed_outcome_counts_come_from_the_fallback_reply() {
    let native_fault = r#"{"preferences":null,"patterns":[],"workflows":[]}"#;
    let harness = Harness::new("salve-fallback-counts", native_fault, VALID_REPLY).await;
    harness
        .save_prompt("session-1", "message-1", "please fix the parser")
        .await;

    let outcome = harness.run(1).await.expect("the fallback round completes");
    assert_eq!(
        harness.gateway.external_calls(),
        1,
        "the native payload fault triggers the external fallback"
    );
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: 1,
            accepted: 1,
            dropped: 0,
        },
        "counts come from the external reply that replaced the native fault"
    );
}

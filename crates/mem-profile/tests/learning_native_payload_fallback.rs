//! Issue 178/179 — a payload *shape* fault on the native arm falls back to the
//! external provider exactly once (provenance-guarded), and payload faults
//! carry their own reason token instead of `save`.
//!
//! Issue 179 narrowed what still falls back: an item-level fault is now
//! salvaged and the round completes (the measured reply moved to
//! `profile_salvage.rs`), so these fixtures use a structural fault — a section
//! that is not an array, or a null top-level member — where the reply as a
//! whole is unusable. Only such a `Payload` fault may fall back (never `Json`,
//! never an external raw).

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use mem_profile::ProfileError;
use mem_profile::learning_lock::{LearningLock, LearningLockOptions};
use mem_profile::learning_service::{
    AnalysisContext, AnalysisError, AnalysisGateway, LearningOutcome, LearningRound, ProfileWriter,
    PromptLedger,
};
use mem_profile::profile_store::{Profile, ProfileData, ProfileUpdates};
use mem_profile::prompt::UserPrompt;
use mem_profile::validation::validate_analysis_value;
use mem_store::db::BoxFuture;

/// The captured native reply, byte-for-byte (no trailing newline).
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

/// A schema-valid external reply (one fully specified preference).
const VALID_REPLY: &str = r#"{"preferences":[{"category":"style","description":"Prefers concise answers","confidence":0.5,"evidence":["please keep it short"]}],"patterns":[],"workflows":[]}"#;

const PROMPTS: usize = 10;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        Self(common::temp_dir(prefix))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        common::cleanup_temp_dir(&self.0);
    }
}

fn prompts() -> Vec<UserPrompt> {
    (0..PROMPTS)
        .map(|index| UserPrompt {
            id: format!("prompt-{index}"),
            session_id: "session-1".to_string(),
            message_id: format!("msg-{index}"),
            project_path: Some("/workspace".to_string()),
            content: format!("Request number {index}"),
            created_at: index as i64 + 1,
            captured: false,
            user_learning_captured: false,
            linked_memory_id: None,
            capture_attempts: 0,
            provider_id: None,
            model_id: None,
        })
        .collect()
}

/// A ledger whose pending count is observable and whose marks decrement it.
struct SpyLedger {
    pending: Arc<AtomicI64>,
    marks: Arc<AtomicUsize>,
    prompts: Vec<UserPrompt>,
}

impl PromptLedger for SpyLedger {
    fn count_unanalyzed(&self, _user_id: &str) -> BoxFuture<'_, Result<i64, ProfileError>> {
        let pending = self.pending.load(Ordering::Acquire);
        Box::pin(async move { Ok(pending) })
    }

    fn get_prompts_for_learning(
        &self,
        _limit: i64,
        _user_id: &str,
    ) -> BoxFuture<'_, Result<Vec<UserPrompt>, ProfileError>> {
        let prompts = self.prompts.clone();
        Box::pin(async move { Ok(prompts) })
    }

    fn distinct_user_ids_for_learning(&self) -> BoxFuture<'_, Result<Vec<String>, ProfileError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn mark_many(&self, ids: Vec<String>) -> BoxFuture<'_, Result<(), ProfileError>> {
        self.marks.fetch_add(1, Ordering::AcqRel);
        self.pending.fetch_sub(ids.len() as i64, Ordering::AcqRel);
        Box::pin(async move { Ok(()) })
    }
}

/// One existing profile, updated in place.
struct SpyProfiles;

impl ProfileWriter for SpyProfiles {
    fn get_active_profile<'a>(
        &'a self,
        user_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<Profile>, ProfileError>> {
        let user_id = user_id.to_string();
        Box::pin(async move {
            Ok(Some(Profile {
                id: "profile-1".to_string(),
                user_id,
                display_name: "Unknown".to_string(),
                user_name: "unknown".to_string(),
                user_email: "test@example.com".to_string(),
                profile_data: r#"{"preferences":[],"patterns":[],"workflows":[]}"#.to_string(),
                version: 1,
                created_at: 1,
                last_analyzed_at: 1,
                total_prompts_analyzed: 0,
                is_active: true,
            }))
        })
    }

    fn merge_profile_data<'a>(
        &'a self,
        existing: &'a ProfileData,
        _updates: &'a ProfileUpdates,
        _profile_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ProfileData, ProfileError>> {
        Box::pin(async move { Ok(existing.clone()) })
    }

    fn update_profile<'a>(
        &'a self,
        _profile_id: &'a str,
        _data: &'a ProfileData,
        _prompts_analyzed: i64,
        _change_summary: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProfileError>> {
        Box::pin(async move { Ok(true) })
    }

    fn create_profile<'a>(
        &'a self,
        _user_id: &'a str,
        _display_name: &'a str,
        _user_name: &'a str,
        _user_email: &'a str,
        _data: &'a ProfileData,
        _prompts_analyzed: i64,
    ) -> BoxFuture<'a, Result<String, ProfileError>> {
        Box::pin(async move { Ok("profile-created".to_string()) })
    }
}

/// What one arm answers.
#[derive(Clone)]
enum Reply {
    Ok(String),
    Provider(String),
}

impl Reply {
    fn result(&self) -> Result<String, AnalysisError> {
        match self {
            Reply::Ok(raw) => Ok(raw.clone()),
            Reply::Provider(message) => Err(AnalysisError::Provider(message.clone())),
        }
    }
}

struct SpyGateway {
    native: Reply,
    external: Reply,
    configured: bool,
    native_calls: AtomicUsize,
    external_calls: AtomicUsize,
}

impl SpyGateway {
    fn native_calls(&self) -> usize {
        self.native_calls.load(Ordering::Acquire)
    }

    fn external_calls(&self) -> usize {
        self.external_calls.load(Ordering::Acquire)
    }
}

impl AnalysisGateway for SpyGateway {
    fn native_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        self.native_calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async move { self.native.result() })
    }

    fn external_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        self.external_calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async move { self.external.result() })
    }

    fn external_configured(&self) -> bool {
        self.configured
    }
}

struct Observed {
    pending: Arc<AtomicI64>,
    marks: Arc<AtomicUsize>,
    gateway: Arc<SpyGateway>,
}

async fn run(
    dir: &TempDir,
    native: Reply,
    external: Reply,
    configured: bool,
) -> (Result<LearningOutcome, ProfileError>, Observed) {
    let pending = Arc::new(AtomicI64::new(PROMPTS as i64));
    let marks = Arc::new(AtomicUsize::new(0));
    let gateway = Arc::new(SpyGateway {
        native,
        external,
        configured,
        native_calls: AtomicUsize::new(0),
        external_calls: AtomicUsize::new(0),
    });
    let lock = Arc::new(LearningLock::new(LearningLockOptions::new(
        dir.path().to_path_buf(),
        common::store_config(dir.path().to_path_buf()),
    )));
    let round = LearningRound::new(
        Arc::new(SpyLedger {
            pending: pending.clone(),
            marks: marks.clone(),
            prompts: prompts(),
        }),
        Arc::new(SpyProfiles),
        gateway.clone(),
        lock,
        Arc::new(|| true),
        PROMPTS as i64,
    );
    let observed = Observed {
        pending,
        marks,
        gateway,
    };
    (round.run(0, "test@example.com").await, observed)
}

/// A structural fault: the section is present but not an array.
fn structural() -> Reply {
    Reply::Ok(r#"{"preferences":{},"patterns":[],"workflows":[]}"#.to_string())
}

fn measured_native() -> Reply {
    Reply::Ok(MEASURED_INCOMPLETE_REPLY.to_string())
}

fn valid() -> Reply {
    Reply::Ok(VALID_REPLY.to_string())
}

#[tokio::test]
async fn test_native_schema_incomplete_payload_salvages_and_marks_the_batch() {
    let dir = TempDir::new("payload-salvage-primary");
    let (outcome, observed) = run(&dir, measured_native(), valid(), true).await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => panic!(
            "an item-level fault must be salvaged and complete: {error:?} (pending {}, marks {})",
            observed.pending.load(Ordering::Acquire),
            observed.marks.load(Ordering::Acquire)
        ),
    };
    assert_eq!(
        outcome,
        LearningOutcome::Completed {
            prompts: PROMPTS,
            accepted: 10,
            dropped: 8,
        }
    );
    assert_eq!(
        observed.pending.load(Ordering::Acquire),
        0,
        "pending falls by 10"
    );
    assert_eq!(
        observed.marks.load(Ordering::Acquire),
        1,
        "the batch is marked once"
    );
    assert_eq!(observed.gateway.native_calls(), 1);
    assert_eq!(
        observed.gateway.external_calls(),
        0,
        "a salvaged reply never reaches the external provider"
    );
}

#[tokio::test]
async fn test_native_payload_fallback_calls_external_at_most_once() {
    let dir = TempDir::new("payload-fallback-at-most-once");
    let (outcome, observed) = run(&dir, structural(), valid(), true).await;
    let native_calls = observed.gateway.native_calls();
    let external_calls = observed.gateway.external_calls();
    assert_eq!(
        (outcome.is_ok(), native_calls, external_calls),
        (true, 1, 1),
        "the at-most-once fixture completes; error={:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn test_native_schema_incomplete_payload_without_external_provider_returns_payload_error() {
    let dir = TempDir::new("payload-guard");
    let (outcome, observed) = run(&dir, structural(), valid(), false).await;
    let error = outcome.expect_err("without an external provider the payload fault propagates");
    assert_eq!(
        (
            error.failure_reason(),
            observed.marks.load(Ordering::Acquire),
            observed.pending.load(Ordering::Acquire),
            observed.gateway.external_calls(),
        ),
        ("payload", 0, PROMPTS as i64, 0),
        "guard: token, marks, pending, external calls"
    );
    let message = error.message();
    let first = message.split("; ").next().unwrap_or_default();
    assert_eq!(
        first, "preferences must be an array",
        "the structural sentence is preserved verbatim"
    );
}

#[tokio::test]
async fn test_native_transport_fault_then_invalid_external_payload_does_not_retry_external() {
    let dir = TempDir::new("payload-provenance");
    let (outcome, observed) = run(
        &dir,
        Reply::Provider("native transport fault".to_string()),
        structural(),
        true,
    )
    .await;
    let error = outcome.expect_err("an invalid external payload is not re-submitted");
    assert_eq!(
        (
            error.failure_reason(),
            observed.gateway.native_calls(),
            observed.gateway.external_calls(),
            observed.pending.load(Ordering::Acquire),
        ),
        ("payload", 1, 1, PROMPTS as i64),
        "provenance: token, native calls, external calls, pending"
    );
    assert_eq!(observed.marks.load(Ordering::Acquire), 0, "zero marks");
}

#[tokio::test]
async fn test_non_json_native_reply_does_not_fall_back() {
    let dir = TempDir::new("payload-no-fallback-json");
    let (outcome, observed) = run(&dir, Reply::Ok("not json".to_string()), valid(), true).await;
    let error = outcome.expect_err("a JSON-decode fault is not fallback-eligible");
    assert_eq!(
        (
            error.failure_reason(),
            observed.gateway.external_calls(),
            observed.pending.load(Ordering::Acquire),
        ),
        ("json", 0, PROMPTS as i64),
        "a non-JSON native reply never falls back"
    );
}

#[test]
fn test_payload_and_store_faults_carry_distinct_tokens() {
    let value: serde_json::Value =
        serde_json::from_str(r#"{"preferences":{},"patterns":[],"workflows":[]}"#)
            .expect("the structural fixture is valid JSON");
    let payload = validate_analysis_value(&value).expect_err("a non-array section is structural");
    assert_eq!(payload.failure_reason(), "payload");

    let store = ProfileError::Store(mem_store::error::StoreError::Json {
        message: "x".into(),
    });
    assert_eq!(store.failure_reason(), "store");
}

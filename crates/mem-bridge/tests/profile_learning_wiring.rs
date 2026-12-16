//! Issue 48 / A1 — the wired profile learner, end to end.
//!
//! The real `UserPromptManager`, `ProfileStore` and `LearningLock` sit behind
//! the learner; only the provider boundary, the event sink and (for the race)
//! the scheduling clock are spies. Every assertion is therefore about what the
//! wiring actually writes, retries, arms or emits.
//!
//! Tests:
//! - `test_record_filters_injected_blocks_before_write`
//! - `test_record_is_idempotent_on_message_id_retry`
//! - `test_record_skips_a_capture_without_prompt_id`
//! - `test_two_idle_events_inside_one_window_produce_one_round`
//! - `test_unknown_identity_builds_no_learner`
//! - `test_composition_passes_an_explicit_identity`
//! - `test_manual_only_arm_makes_the_manual_provider_native`
//! - `test_learning_gateway_binds_the_learning_constructor`
//! - `test_concurrent_round_drives_are_serialized_by_the_round_flag`
//! - `test_learning_canary_never_enters_any_log_channel`
//! - `test_round_failures_are_typed_not_panics`
//! - `test_round_failure_event_carries_the_closed_reason_token`
//! - `test_shutdown_flag_stops_run_due_between_rounds`

mod common;

/// A flag that never flips: the default argument for every drive that is not
/// testing shutdown.
static NEVER_SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// The identity the record-path fixtures stamp (the learner's round is built
/// for it, so the record tests prove the ARGUMENT is what lands).
const TEST_IDENTITY: &str = "probe@example.com";
const CANARY_PROMPT: &str = "CANARY-PROMPT-7f3a";
const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(10);

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;

use mem_bridge::capture::CaptureParams;
use mem_bridge::composition::build_composed_runtime;
use mem_bridge::engine::{Engine, EngineConfig, spawn_profile_learning_tick};
use mem_bridge::identity::UNKNOWN_USER_ID;
use mem_bridge::profile_learning::{
    ProfileLearning, RecordOutcome, build_learning_gateway, build_profile_learning,
};
use mem_core::config::{Config, ConfigPaths, MemoryProvider};
use mem_store::db::BoxFuture;

use mem_ai::privacy::PrivacyConfig;
use mem_ai::provider::{HttpRequest, HttpResponse, HttpTransport, ProviderError};

use mem_profile::learning_lock::{LearningLock, LearningLockOptions};
use mem_profile::learning_service::{
    AnalysisContext, AnalysisError, AnalysisGateway, LearningOutcome, LearningRound, ProfileWriter,
    RoundEventSink,
};
use mem_profile::profile_store::{
    Profile, ProfileConfig, ProfileData, ProfileStore, ProfileUpdates,
};
use mem_profile::prompt::{UserPrompt, UserPromptManager};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// The prompt a capture carried, with `promptId` when one was present.
fn params(prompt_id: Option<&str>, transcript: &str) -> CaptureParams {
    CaptureParams {
        session_id: "session-1".to_string(),
        capture_id: "capture-1".to_string(),
        project_id: "/workspace".to_string(),
        agent_id: "agent-1".to_string(),
        agent_name: None,
        parent_session_id: None,
        transcript: Some(transcript.to_string()),
        summary: None,
        metadata: prompt_id.map(|id| json!({ "promptId": id })),
        raw_context: None,
        agent_role: None,
        vault: false,
    }
}

/// Records every event the learner and the round emit.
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

    fn emitted(&self) -> usize {
        self.events.lock().expect("events lock").len()
    }

    fn all_text(&self) -> String {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .map(|(event, detail)| format!("{event} {detail}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The parsed detail of the FIRST event with this name, if any.
    ///
    /// `emit` stores `detail.to_string()`, so the getter re-parses that string.
    fn detail(&self, event: &str) -> Option<serde_json::Value> {
        let events = self.events.lock().expect("events lock");
        let (_, detail) = events.iter().find(|(name, _)| name == event)?;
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

/// `ProfileError` under a short alias (the trait's own return type).
type ProfileErrorAlias = mem_profile::ProfileError;

/// A writer that counts writes instead of touching a profile database.
#[derive(Default)]
struct CountingWriter {
    writes: Arc<AtomicUsize>,
    /// `(user_id, marker)` per created profile; the marker is the sole
    /// preference's description, or `None` for any other cardinality.
    created: Mutex<Vec<(String, Option<String>)>>,
}

impl ProfileWriter for CountingWriter {
    fn get_active_profile<'a>(
        &'a self,
        _user_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<Profile>, ProfileErrorAlias>> {
        Box::pin(async { Ok(None) })
    }

    fn merge_profile_data<'a>(
        &'a self,
        existing: &'a ProfileData,
        _updates: &'a ProfileUpdates,
        _profile_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ProfileData, ProfileErrorAlias>> {
        Box::pin(async move { Ok(existing.clone()) })
    }

    fn update_profile<'a>(
        &'a self,
        _profile_id: &'a str,
        _data: &'a ProfileData,
        _prompts_analyzed: i64,
        _change_summary: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProfileErrorAlias>> {
        self.writes.fetch_add(1, Ordering::AcqRel);
        Box::pin(async { Ok(true) })
    }

    fn create_profile<'a>(
        &'a self,
        user_id: &'a str,
        _display_name: &'a str,
        _user_name: &'a str,
        _user_email: &'a str,
        data: &'a ProfileData,
        _prompts_analyzed: i64,
    ) -> BoxFuture<'a, Result<String, ProfileErrorAlias>> {
        self.writes.fetch_add(1, Ordering::AcqRel);
        let marker = match data.preferences.as_slice() {
            [only] => Some(only.description.clone()),
            _ => None,
        };
        // The lock is released at the end of this statement, before any await.
        self.created
            .lock()
            .expect("created lock")
            .push((user_id.to_owned(), marker));
        Box::pin(async { Ok("profile-1".to_string()) })
    }
}

/// How the spy gateway answers a native call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Failure {
    None,
    ProviderMessage(&'static str),
    InvalidJson,
    /// Answers each batch with the marker of its single prompt (T1 only).
    PromptMarker,
    /// A native reply whose `preferences` member is not an array (one
    /// structural sentence: the reply as a whole is unusable).
    SchemaIncomplete,
    /// A native reply whose `preferences` member is null (one structural
    /// sentence naming the member).
    NullMember,
    /// Per-identity mixed counts: `counts-alpha prompt` answers 2 valid
    /// patterns + 1 refused preference, `counts-beta prompt` answers 1 valid
    /// pattern + 2 refused preferences.
    MixedCounts,
    /// Two valid patterns and one out-of-range preference.
    TwoPatternsOneInvalid,
}

/// A gateway that counts native calls and optionally parks inside one.
struct SpyGateway {
    native_calls: AtomicUsize,
    canary_calls: AtomicUsize,
    failure: Failure,
    entered: Option<Arc<tokio::sync::Notify>>,
    release: Option<Arc<tokio::sync::Notify>>,
}

impl SpyGateway {
    fn counting() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::None,
            entered: None,
            release: None,
        })
    }

    fn failing() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::ProviderMessage("provider fault"),
            entered: None,
            release: None,
        })
    }

    fn failing_with(message: &'static str) -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::ProviderMessage(message),
            entered: None,
            release: None,
        })
    }

    /// T1 observation: a successful answer whose one preference marks the
    /// prompt it was handed (`alpha prompt` or `beta prompt`).
    fn marking() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::PromptMarker,
            entered: None,
            release: None,
        })
    }

    /// A provider that answers with a payload that is not JSON: the round's
    /// parse turns it into `ProfileError::Json`, a different variant from the
    /// `Analysis` one `failing()` produces.
    fn invalid_json() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::InvalidJson,
            entered: None,
            release: None,
        })
    }

    fn parked(entered: Arc<tokio::sync::Notify>, release: Arc<tokio::sync::Notify>) -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::None,
            entered: Some(entered),
            release: Some(release),
        })
    }

    fn schema_incomplete() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::SchemaIncomplete,
            entered: None,
            release: None,
        })
    }

    fn null_member() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::NullMember,
            entered: None,
            release: None,
        })
    }

    fn mixed_counts() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::MixedCounts,
            entered: None,
            release: None,
        })
    }

    fn two_patterns_one_invalid() -> Arc<Self> {
        Arc::new(Self {
            native_calls: AtomicUsize::new(0),
            canary_calls: AtomicUsize::new(0),
            failure: Failure::TwoPatternsOneInvalid,
            entered: None,
            release: None,
        })
    }

    fn calls(&self) -> usize {
        self.native_calls.load(Ordering::Acquire)
    }

    fn canary_calls(&self) -> usize {
        self.canary_calls.load(Ordering::Acquire)
    }
}

/// The marker reply for one batch: exactly one known prompt yields its marker;
/// any other batch is a fixed synthetic fixture failure, never a default.
fn marker_reply(prompts: &[UserPrompt]) -> Result<String, AnalysisError> {
    let description = match prompts {
        [only] if only.content == "alpha prompt" => "profile-marker-alpha",
        [only] if only.content == "beta prompt" => "profile-marker-beta",
        _ => return Err(AnalysisError::Provider("unexpected batch".to_string())),
    };
    Ok(json!({
        "preferences": [{
            "category": "workflow",
            "description": description,
            "confidence": 0.5,
            "evidence": ["synthetic evidence"]
        }],
        "patterns": [],
        "workflows": []
    })
    .to_string())
}

/// A native reply whose one preference omits `confidence` and `evidence`:
/// exactly two validation sentences, the first about `confidence`.
fn schema_incomplete_reply() -> String {
    json!({
        "preferences": 5,
        "patterns": [],
        "workflows": []
    })
    .to_string()
}

/// A native reply with a null top-level member: exactly one structural
/// sentence (`Field 'preferences' is null or undefined`).
fn null_member_reply() -> String {
    json!({
        "preferences": null,
        "patterns": [],
        "workflows": []
    })
    .to_string()
}

/// Reply-text canary: the tick log may never carry the model's item text.
const CANARY_ITEM: &str = "CANARY-REPLY-ITEM-196";

/// A reply with `patterns` valid patterns and `dropped` out-of-range
/// preferences (`confidence: 2.0`), each description carrying the canary.
fn counted_reply(patterns: usize, dropped: usize) -> String {
    let patterns: Vec<serde_json::Value> = (0..patterns)
        .map(|index| {
            json!({
                "category": "explicit",
                "description": format!("{CANARY_ITEM} valid pattern {index} kept"),
            })
        })
        .collect();
    let preferences: Vec<serde_json::Value> = (0..dropped)
        .map(|index| {
            json!({
                "category": "style",
                "description": format!("{CANARY_ITEM} refused preference {index}"),
                "confidence": 2.0,
                "evidence": ["synthetic evidence"],
            })
        })
        .collect();
    json!({
        "preferences": preferences,
        "patterns": patterns,
        "workflows": [],
    })
    .to_string()
}

/// Per-identity mixed counts (`Failure::MixedCounts`); any other batch is a
/// fixed synthetic fixture failure, never a default.
fn mixed_counts_reply(prompts: &[UserPrompt]) -> Result<String, AnalysisError> {
    let (accepted, dropped) = match prompts {
        [only] if only.content == "counts-alpha prompt" => (2, 1),
        [only] if only.content == "counts-beta prompt" => (1, 2),
        _ => return Err(AnalysisError::Provider("unexpected batch".to_string())),
    };
    Ok(counted_reply(accepted, dropped))
}

impl AnalysisGateway for SpyGateway {
    fn native_complete<'a>(
        &'a self,
        context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        let call = self.native_calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async move {
            // Only the FIRST call parks: a mutant that drops the shutdown check
            // then drives a second round that completes instead of hanging.
            if call == 0 {
                if let Some(entered) = self.entered.as_ref() {
                    entered.notify_one();
                }
                if let Some(release) = self.release.as_ref() {
                    release.notified().await;
                }
            }
            match self.failure {
                Failure::ProviderMessage(message) => {
                    if matches!(context.prompts.as_slice(), [only] if only.content == CANARY_PROMPT)
                    {
                        self.canary_calls.fetch_add(1, Ordering::AcqRel);
                    }
                    Err(AnalysisError::Provider(message.to_string()))
                }
                Failure::InvalidJson => Ok("not json".to_string()),
                Failure::SchemaIncomplete => Ok(schema_incomplete_reply()),
                Failure::NullMember => Ok(null_member_reply()),
                Failure::PromptMarker => marker_reply(&context.prompts),
                Failure::MixedCounts => mixed_counts_reply(&context.prompts),
                Failure::TwoPatternsOneInvalid => Ok(counted_reply(2, 1)),
                Failure::None => {
                    Ok(r#"{"preferences":[],"patterns":[],"workflows":[]}"#.to_string())
                }
            }
        })
    }

    fn external_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        // `external_configured()` is false, so a native fault propagates and
        // this arm is unreachable by contract; it answers success so a leaked
        // call would show up as a completed round instead of an error.
        Box::pin(async { Ok(r#"{"preferences":[],"patterns":[],"workflows":[]}"#.to_string()) })
    }

    fn external_configured(&self) -> bool {
        false
    }
}

/// Builds a learner over a real prompt store and lock, with spy seams.
fn build_learner(
    root: &Path,
    sink: Arc<SpySink>,
    gateway: Arc<dyn AnalysisGateway>,
    threshold: i64,
) -> (
    Arc<ProfileLearning>,
    Arc<UserPromptManager>,
    Arc<CountingWriter>,
) {
    let store_config = common::store_config(root.to_path_buf());
    let prompts = Arc::new(UserPromptManager::new(
        root.to_path_buf(),
        store_config.clone(),
        3,
    ));
    let lock = Arc::new(LearningLock::new(LearningLockOptions::new(
        root.to_path_buf(),
        store_config,
    )));
    let writer = Arc::new(CountingWriter {
        writes: Arc::new(AtomicUsize::new(0)),
        created: Mutex::default(),
    });
    let round = LearningRound::new(
        Arc::new(mem_profile::learning_service::PromptLedgerAdapter::new(
            prompts.clone(),
        )),
        writer.clone(),
        gateway,
        lock,
        Arc::new(|| true),
        threshold,
    )
    .with_event_sink(sink.clone());
    let learning = Arc::new(ProfileLearning::new(
        Arc::new(round),
        prompts.clone(),
        PrivacyConfig::default(),
        sink,
    ));
    (learning, prompts, writer)
}

/// T7e (r21): an enumeration failure ends the tick before any provider entry,
/// and its one failure event carries only the closed `store` token.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_enumeration_failure_emits_one_closed_event_without_provider_entry() {
    use std::path::PathBuf;

    use mem_profile::learning_service::PromptLedgerAdapter;
    use mem_store::db::{ConnectFactory, ConnectOptions, DbHandle};
    use mem_store::error::{OpenDirection, StoreError};

    /// Refuses every open and counts the attempts; no DB or lock is touched.
    struct RefuseEnumerationOpen {
        opens: AtomicUsize,
    }

    impl ConnectFactory for RefuseEnumerationOpen {
        fn connect(
            &self,
            path: PathBuf,
            _opts: ConnectOptions,
        ) -> BoxFuture<'static, Result<DbHandle, StoreError>> {
            self.opens.fetch_add(1, Ordering::AcqRel);
            Box::pin(std::future::ready(Err(StoreError::OpenBlocked {
                db_path: path,
                direction: OpenDirection::LegacyAuthority,
            })))
        }
    }

    let failing_root = common::TestDir::new("enum-open-CANARY-PATH-175");
    let good_root = common::TestDir::new("profile-learning-enum-good");
    let factory = Arc::new(RefuseEnumerationOpen {
        opens: AtomicUsize::new(0),
    });
    let failing_prompts = Arc::new(UserPromptManager::with_factory(
        failing_root.path().to_path_buf(),
        common::store_config(failing_root.path().to_path_buf()),
        factory.clone(),
        3,
    ));
    assert!(
        failing_prompts
            .db_path()
            .to_string_lossy()
            .contains("CANARY-PATH-175"),
        "the refusing store sits under the canary path"
    );

    // The round reads a separate, healthy store holding one pending row.
    let good_prompts = Arc::new(UserPromptManager::new(
        good_root.path().to_path_buf(),
        common::store_config(good_root.path().to_path_buf()),
        3,
    ));
    good_prompts
        .save_prompt(
            "session-good",
            "message-good",
            "/good",
            "a good prompt",
            Some(TEST_IDENTITY),
        )
        .await
        .expect("the healthy store records the row");
    assert_eq!(
        good_prompts
            .count_unanalyzed_for_user_learning(TEST_IDENTITY)
            .await
            .expect("count the good row"),
        1,
        "one pending row for the round's identity before the drive"
    );

    let _ = sink();
    let sink = Arc::new(SpySink::default());
    let gateway = SpyGateway::failing();
    let round = LearningRound::new(
        Arc::new(PromptLedgerAdapter::new(good_prompts)),
        Arc::new(CountingWriter::default()),
        gateway.clone(),
        learning_lock(good_root.path()),
        Arc::new(|| true),
        1,
    )
    .with_event_sink(sink.clone());
    let learning = ProfileLearning::new(
        Arc::new(round),
        failing_prompts,
        PrivacyConfig::default(),
        sink.clone(),
    );

    assert!(learning.arm("session-1", 0), "the arm is pending");
    let early = learning.run_due(9_999, &NEVER_SHUTDOWN).await;
    assert_eq!(early.due, 0, "no Learn job is due before the debounce");
    assert_eq!(
        factory.opens.load(Ordering::Acquire),
        0,
        "no prompt-store open before the due tick"
    );
    assert_eq!(sink.count("profile.learning_round_failed"), 0);

    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(
        gateway.calls(),
        0,
        "enumeration failure must not enter a provider (opens {}, first failure {:?})",
        factory.opens.load(Ordering::Acquire),
        sink.detail("profile.learning_round_failed"),
    );
    assert_eq!(factory.opens.load(Ordering::Acquire), 1, "one refused open");
    assert_eq!(tick.due, 1);
    assert_eq!(tick.failed, 1, "the enumeration failure counts once");
    assert_eq!(tick.completed, 0);
    assert!(tick.outcomes.is_empty());
    assert_eq!(
        sink.count("profile.learning_round_failed"),
        1,
        "exactly one failure event"
    );
    assert_eq!(
        sink.detail("profile.learning_round_failed"),
        Some(json!({"kind": "round", "reason": "store"})),
        "the detail is exactly the closed token"
    );

    // Positive file control, so the absence below is evidence.
    mem_core::logging::log("enum-control", None);
    assert!(
        sink_text().contains("enum-control"),
        "the control line must land in the sink file before the absence is read"
    );
    assert!(
        !sink_text().contains("CANARY-PATH-175"),
        "the storage path never reaches the log file"
    );
    assert!(
        !sink.all_text().contains("CANARY-PATH-175"),
        "the storage path never reaches the spy sink"
    );
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

fn load_config(home: &Path) -> Config {
    let dir = home.join(".config").join("opencode");
    std::fs::create_dir_all(&dir).expect("create the config dir");
    std::fs::write(dir.join("opencode-mem.json"), "{}").expect("write the config");
    let env: BTreeMap<String, String> = [("HOME".to_string(), home.display().to_string())]
        .into_iter()
        .collect();
    Config::load(&ConfigPaths::standard(home), &env).expect("the config loads")
}

/// The documented complete manual block, pointed at loopback (never dialled).
fn with_manual_block(config: &mut Config) {
    config.memory_provider = MemoryProvider::OpenAiChat;
    config.memory_provider_claimed = true;
    config.memory_model = Some("test-model".to_string());
    config.memory_api_url = Some("http://127.0.0.1:9/v1".to_string());
    config.memory_api_key = Some("sk-test-not-a-placeholder".to_string());
}

fn profile_store(root: &Path) -> Arc<ProfileStore> {
    Arc::new(ProfileStore::new(
        root.to_path_buf(),
        common::store_config(root.to_path_buf()),
        ProfileConfig::default(),
    ))
}

fn learning_lock(root: &Path) -> Arc<LearningLock> {
    Arc::new(LearningLock::new(LearningLockOptions::new(
        root.to_path_buf(),
        common::store_config(root.to_path_buf()),
    )))
}

// ---------------------------------------------------------------------------
// Record
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_record_filters_injected_blocks_before_write() {
    let dir = common::TestDir::new("profile-learning-filter");
    let sink = Arc::new(SpySink::default());
    let (learning, prompts, _writes) =
        build_learner(dir.path(), sink.clone(), SpyGateway::counting(), 1);

    let outcome = learning
        .record(
            &params(
                Some("p-filter"),
                "<!-- OMO_INTERNAL_INITIATOR -->\nplease fix the parser",
            ),
            Some(TEST_IDENTITY),
        )
        .await;
    assert!(
        matches!(outcome, RecordOutcome::Recorded { .. }),
        "recording must succeed: {outcome:?}"
    );

    let rows = prompts
        .get_prompts_for_user_learning(10, TEST_IDENTITY)
        .await
        .expect("the ledger reads");
    assert_eq!(rows.len(), 1);
    assert!(
        !rows[0].content.contains("OMO_INTERNAL_INITIATOR"),
        "the injected marker must never reach disk: {:?}",
        rows[0].content
    );
    assert!(rows[0].content.contains("please fix the parser"));
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_record_is_idempotent_on_message_id_retry() {
    let dir = common::TestDir::new("profile-learning-idempotent");
    let sink = Arc::new(SpySink::default());
    let (learning, prompts, _writes) = build_learner(dir.path(), sink, SpyGateway::counting(), 1);

    let first = learning
        .record(
            &params(Some("p-retry"), "the same turn"),
            Some(TEST_IDENTITY),
        )
        .await;
    let second = learning
        .record(
            &params(Some("p-retry"), "the same turn"),
            Some(TEST_IDENTITY),
        )
        .await;

    let RecordOutcome::Recorded {
        prompt_row_id: first_id,
    } = first
    else {
        panic!("the first record must land: {first:?}");
    };
    let RecordOutcome::Recorded {
        prompt_row_id: second_id,
    } = second
    else {
        panic!("the retry must resolve the same row: {second:?}");
    };
    assert_eq!(first_id, second_id, "one promptId is one row");

    let rows = prompts
        .get_prompts_for_user_learning(10, TEST_IDENTITY)
        .await
        .expect("the ledger reads");
    assert_eq!(rows.len(), 1, "a retry must not duplicate the row");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_record_skips_a_capture_without_prompt_id() {
    let dir = common::TestDir::new("profile-learning-no-id");
    let sink = Arc::new(SpySink::default());
    let (learning, prompts, _writes) =
        build_learner(dir.path(), sink.clone(), SpyGateway::counting(), 1);

    let outcome = learning
        .record(&params(None, "a turn without an id"), Some(TEST_IDENTITY))
        .await;
    assert_eq!(outcome, RecordOutcome::SkippedNoPromptId);
    assert_eq!(sink.count("profile.learning_record_skipped"), 1);

    let rows = prompts
        .get_prompts_for_user_learning(10, TEST_IDENTITY)
        .await
        .expect("the ledger reads");
    assert!(rows.is_empty(), "no synthetic id may be invented");
}

/// Issue 174: `record` persists the identity it is GIVEN, never the round's
/// own — the accept-time resolution is the single source of both rows.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_record_persists_the_accept_time_identity() {
    let dir = common::TestDir::new("profile-learning-record-identity");
    let sink = Arc::new(SpySink::default());
    let (learning, prompts, _writes) = build_learner(dir.path(), sink, SpyGateway::counting(), 1);

    let outcome = learning
        .record(&params(Some("p-identity"), "a turn"), Some("a@x"))
        .await;
    assert!(
        matches!(outcome, RecordOutcome::Recorded { .. }),
        "{outcome:?}"
    );

    assert_eq!(
        prompts
            .get_prompts_for_user_learning(10, "a@x")
            .await
            .expect("select under the record argument")
            .len(),
        1,
        "the row carries the identity passed to record"
    );
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning("a@x")
            .await
            .expect("count by the accept identity"),
        1,
        "the accept-time identity reaches the row"
    );
    assert!(
        prompts
            .get_prompts_for_user_learning(10, TEST_IDENTITY)
            .await
            .expect("select under the round's identity")
            .is_empty(),
        "record never substitutes the round's identity"
    );
}

// ---------------------------------------------------------------------------
// Debounce and identity
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_two_idle_events_inside_one_window_produce_one_round() {
    let dir = common::TestDir::new("profile-learning-debounce");
    let sink = Arc::new(SpySink::default());
    let gateway = SpyGateway::counting();
    let (learning, prompts, _writes) = build_learner(dir.path(), sink, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-1",
            "message-1",
            "/workspace",
            "debounce request",
            Some(TEST_IDENTITY),
        )
        .await
        .expect("seed the debounce row");
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning(TEST_IDENTITY)
            .await
            .expect("count the debounce row"),
        1
    );

    assert!(learning.arm("session-1", 0), "the first idle arms");
    assert!(
        learning.arm("session-1", 2_000),
        "a second idle inside the window replaces the deadline"
    );

    let early = learning.run_due(9_999, &NEVER_SHUTDOWN).await;
    assert_eq!(early.due, 0, "the original 10 s deadline is gone");
    assert_eq!(gateway.calls(), 0);

    // Intermediate probe between the original and replaced deadlines (r21 T12).
    let mid = learning.run_due(10_500, &NEVER_SHUTDOWN).await;
    assert_eq!(mid.due, 0, "no arm is due between the two deadlines");

    let first = learning.run_due(12_000, &NEVER_SHUTDOWN).await;
    assert_eq!(first.due, 1, "the replaced deadline is 12 000");
    assert_eq!(first.completed, 1);
    assert_eq!(gateway.calls(), 1);

    let again = learning.run_due(12_001, &NEVER_SHUTDOWN).await;
    assert_eq!(again.due, 0, "poll_due removes the arm it observed");
    assert!(again.outcomes.is_empty());
    assert_eq!(gateway.calls(), 1, "one window, one round");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_unknown_identity_builds_learner_and_run_due_skips_it() {
    let dir = common::TestDir::new("profile-learning-identity");
    let home = common::TestDir::new("profile-learning-identity-home");
    let mut config = load_config(home.path());
    with_manual_block(&mut config);

    let prompts = Arc::new(UserPromptManager::new(
        dir.path().to_path_buf(),
        common::store_config(dir.path().to_path_buf()),
        3,
    ));
    prompts
        .save_prompt(
            "session-u",
            "message-u",
            "/u",
            "unknown-scope prompt",
            Some(UNKNOWN_USER_ID),
        )
        .await
        .expect("seed the stored unknown row");
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning(UNKNOWN_USER_ID)
            .await
            .expect("count the stored unknown row"),
        1,
        "one stored unknown row before the old build"
    );

    let sink = Arc::new(SpySink::default());
    let built = build_profile_learning(
        &config,
        UNKNOWN_USER_ID,
        prompts.clone(),
        profile_store(dir.path()),
        learning_lock(dir.path()),
        None,
        sink.clone(),
    );
    assert_eq!(
        built.as_ref().map(|_| ()),
        Some(()),
        "unknown launch identity builds with a provider arm"
    );
    let learning = built.expect("unwrap the built learner");
    assert!(learning.arm("session-u", 0));
    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(tick.due, 1);
    assert_eq!(tick.failed, 0);
    assert!(
        tick.outcomes.is_empty(),
        "the tick skips the stored unknown row"
    );

    // Whitespace alone still rejects, with one identity-unknown event.
    let whitespace_sink = Arc::new(SpySink::default());
    let rejected = build_profile_learning(
        &config,
        "   ",
        Arc::new(UserPromptManager::new(
            dir.path().to_path_buf(),
            common::store_config(dir.path().to_path_buf()),
            3,
        )),
        profile_store(dir.path()),
        learning_lock(dir.path()),
        None,
        whitespace_sink.clone(),
    );
    assert!(rejected.is_none(), "whitespace is not an identity");
    assert_eq!(
        whitespace_sink.count("profile.learning_identity_unknown"),
        1
    );

    // The positive arm needs a complete manual block (no host in this binary).
    let _built = build_profile_learning(
        &config,
        "probe@example.com",
        Arc::new(UserPromptManager::new(
            dir.path().to_path_buf(),
            common::store_config(dir.path().to_path_buf()),
            3,
        )),
        profile_store(dir.path()),
        learning_lock(dir.path()),
        None,
        Arc::new(SpySink::default()),
    )
    .expect("an explicit identity with a provider arm builds a learner");
}

/// The composition root's embedder seam (never used by this arm).
struct NoopEmbedder;

impl mem_embed::embedder::Embedder for NoopEmbedder {
    fn warmup(
        &self,
    ) -> mem_embed::embedder::BoxFuture<'_, Result<(), mem_embed::error::EmbedError>> {
        Box::pin(async { Ok(()) })
    }

    fn embed(
        &self,
        _text: &str,
    ) -> mem_embed::embedder::BoxFuture<'_, Result<Vec<f32>, mem_embed::error::EmbedError>> {
        Box::pin(async { Ok(vec![0.0; 8]) })
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_composition_passes_an_explicit_identity() {
    let root = common::TestDir::new("profile-learning-composition");
    let home = common::TestDir::new("profile-learning-composition-home");
    let mut config = load_config(home.path());
    config.storage_path = root.path().to_path_buf();
    config.embedding_dimensions = 8;
    with_manual_block(&mut config);
    config.user_email_override = Some("probe@example.com".to_string());

    let runtime = build_composed_runtime(root.path(), &config, Arc::new(NoopEmbedder), None)
        .await
        .expect("the runtime composes");
    let learning = runtime
        .learning
        .expect("the composition wires the learner when an identity and arm exist");
    runtime
        .prompts
        .save_prompt(
            "session-other",
            "message-other",
            "/other",
            "other prompt",
            Some("other@example.com"),
        )
        .await
        .expect("seed a non-override identity");
    assert!(learning.arm("session-other", 0));
    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(tick.due, 1, "the arm is due");
    assert_eq!(
        tick.outcomes,
        vec![LearningOutcome::BelowThreshold { count: 1 }],
        "the tick reads the stored identity, not the launch override"
    );
}

// ---------------------------------------------------------------------------
// Provider arm and serialization
// ---------------------------------------------------------------------------

/// Records every outbound HTTP request; answers one analysis document.
#[derive(Default)]
struct RecordingTransport {
    calls: Mutex<Vec<HttpRequest>>,
}

impl HttpTransport for RecordingTransport {
    fn send(
        &self,
        request: HttpRequest,
    ) -> BoxFuture<'static, Result<HttpResponse, ProviderError>> {
        self.calls.lock().expect("calls lock").push(request);
        Box::pin(std::future::ready(Ok(HttpResponse {
            status: 200,
            body: json!({
                "choices": [{
                    "message": {
                        "content": r#"{"preferences":[],"patterns":[],"workflows":[]}"#
                    }
                }]
            })
            .to_string(),
        })))
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_manual_only_arm_makes_the_manual_provider_native() {
    let home = common::TestDir::new("profile-learning-manual-home");
    let mut config = load_config(home.path());
    with_manual_block(&mut config);

    let transport = Arc::new(RecordingTransport::default());
    let manual = mem_bridge::manual_provider::build_manual_provider(&config, transport.clone())
        .expect("the complete block builds")
        .expect("the block is claimed");
    let gateway = build_learning_gateway(&config, None, Some(manual), transport.clone())
        .expect("the arm exists");
    assert!(
        !gateway.external_configured(),
        "with no host the manual provider IS the native arm"
    );

    let context = AnalysisContext {
        prompts: Vec::new(),
        existing_profile: None,
        lang_name: "English".to_string(),
        user_prompt: "PROMPT-SENTINEL".to_string(),
        system_prompt_json: "JSON-MODE-SENTINEL".to_string(),
        system_prompt_tool: "TOOL-MODE-SENTINEL".to_string(),
    };
    let _ = gateway.native_complete(&context).await;

    let calls = transport.calls.lock().expect("calls lock").clone();
    assert_eq!(calls.len(), 1, "native drives exactly one request");
    let body = calls[0]
        .body
        .as_ref()
        .map(|body| body.to_string())
        .unwrap_or_default();
    assert!(
        body.contains("JSON-MODE-SENTINEL"),
        "the JSON-mode system prompt is the native one"
    );
    assert!(
        !body.contains("TOOL-MODE-SENTINEL"),
        "the tool-call prompt belongs to the absent external arm"
    );

    // No manual block ⇒ no arm at all.
    let home = common::TestDir::new("profile-learning-manual-home-empty");
    let empty = load_config(home.path());
    assert!(
        build_learning_gateway(&empty, None, None, Arc::new(RecordingTransport::default()))
            .is_none()
    );
}

/// Records every outbound request and refuses it with a 503, so the attempt
/// count is observable without waiting out a ceiling.
#[derive(Default)]
struct RefusingTransport {
    calls: Mutex<Vec<HttpRequest>>,
}

impl RefusingTransport {
    fn calls(&self) -> Vec<HttpRequest> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl HttpTransport for RefusingTransport {
    fn send(
        &self,
        request: HttpRequest,
    ) -> BoxFuture<'static, Result<HttpResponse, ProviderError>> {
        self.calls.lock().expect("calls lock").push(request);
        Box::pin(std::future::ready(Ok(HttpResponse {
            status: 503,
            body: "{\"error\":\"down\"}".to_owned(),
        })))
    }
}

/// The gateway is built from the caller's transport only when it binds the
/// LEARNING constructor: the configured analysis ceiling and attempt budget
/// must reach the wire. A source-text mention of the constructor name cannot
/// tell the two constructors apart; the request can.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_learning_gateway_binds_the_learning_constructor() {
    let home = common::TestDir::new("profile-learning-gateway-binding");
    let mut config = load_config(home.path());
    with_manual_block(&mut config);
    config.user_profile_analysis_retry_attempts = 2;
    config.user_profile_analysis_timeout_ms = 123_456;

    let transport = Arc::new(RefusingTransport::default());
    let gateway = build_learning_gateway(&config, None, None, transport.clone())
        .expect("a complete manual block is the native arm");

    assert!(
        !gateway.external_configured(),
        "arm 2 has no external fallback to synthesize"
    );
    let context = AnalysisContext {
        prompts: Vec::new(),
        existing_profile: None,
        lang_name: "English".to_string(),
        user_prompt: "PROMPT-SENTINEL".to_string(),
        system_prompt_json: "JSON-MODE-SENTINEL".to_string(),
        system_prompt_tool: "TOOL-MODE-SENTINEL".to_string(),
    };
    assert!(
        gateway.native_complete(&context).await.is_err(),
        "a 503 is a provider fault"
    );
    let calls = transport.calls();
    assert_eq!(
        calls.len(),
        2,
        "the configured analysis attempt budget is the learner's"
    );
    assert_eq!(
        calls[0].timeout,
        std::time::Duration::from_millis(123_456),
        "the configured analysis ceiling is the learner's request budget"
    );
    let body = calls[0]
        .body
        .as_ref()
        .map(|body| body.to_string())
        .unwrap_or_default();
    assert!(
        body.contains("JSON-MODE-SENTINEL"),
        "the JSON-mode prompt is the native one"
    );
    assert!(
        !body.contains("TOOL-MODE-SENTINEL"),
        "the tool-call prompt belongs to the absent external arm"
    );
}

#[mem_store::tokio::test(
    flavor = "multi_thread",
    worker_threads = 2,
    crate = "mem_store::tokio"
)]
async fn test_concurrent_round_drives_are_serialized_by_the_round_flag() {
    let dir = common::TestDir::new("profile-learning-serialize");
    let sink = Arc::new(SpySink::default());
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gateway = SpyGateway::parked(entered.clone(), release.clone());
    let (learning, prompts, writes) = build_learner(dir.path(), sink, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-1",
            "message-1",
            "/workspace",
            "parser request",
            Some(TEST_IDENTITY),
        )
        .await
        .expect("seed before the spawn");
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning(TEST_IDENTITY)
            .await
            .expect("count before the spawn"),
        1
    );

    assert!(learning.arm("session-1", 0));
    let mut first = tokio::spawn({
        let learning = learning.clone();
        async move { learning.run_due(10_000, &NEVER_SHUTDOWN).await }
    });
    if tokio::time::timeout(HANG_GUARD, entered.notified())
        .await
        .is_err()
    {
        first.abort();
        let _ = first.await;
        panic!("T6/T8: provider entry timed out");
    }

    // The re-arm lands WHILE the first drive is inside the provider. It must
    // not block: no scheduler guard is held across the drive.
    assert!(learning.arm("session-1", 10_000));

    // Keep the results, never assert or unwrap before the parked drive is
    // released and reaped: a failed assert here would leave `first` parked.
    let second = tokio::time::timeout(HANG_GUARD, learning.run_due(20_000, &NEVER_SHUTDOWN)).await;

    release.notify_one();
    let joined = match tokio::time::timeout(HANG_GUARD, &mut first).await {
        Ok(joined) => joined,
        Err(_) => {
            first.abort();
            let _ = first.await;
            panic!("T6/T8: join timed out after release");
        }
    };

    let second = second.expect("T6/T8: second tick timed out while the first round was parked");
    assert_eq!(second.due, 1, "the re-armed session is due again");
    assert!(
        second.outcomes.contains(&LearningOutcome::AlreadyRunning),
        "the in-process flag bounces the concurrent drive: {:?}",
        second.outcomes
    );

    let first = joined.expect("the parked drive returns");
    assert_eq!(first.completed, 1);
    assert_eq!(gateway.calls(), 1, "one gateway call, not two");
    assert_eq!(
        writes.writes.load(Ordering::Acquire),
        1,
        "one profile write, not two"
    );
}

// ---------------------------------------------------------------------------
// Logging discipline and typed failures
// ---------------------------------------------------------------------------

/// The process-global sink, installed exactly once per binary.
fn sink() -> mem_core::logging::LogSink {
    static ONCE: OnceLock<mem_core::logging::LogSink> = OnceLock::new();
    ONCE.get_or_init(|| {
        let dir = common::process_temp_dir("profile-learning-log");
        let sink = mem_core::logging::LogSink::new(dir.join("opencode-mem.log"));
        mem_core::logging::init_process_logging(sink.clone())
            .expect("the per-binary sink installs");
        sink
    })
    .clone()
}

/// The rendered lines of the per-binary sink file.
fn sink_text() -> String {
    std::fs::read_to_string(sink().path()).unwrap_or_default()
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_learning_canary_never_enters_any_log_channel() {
    // Install the process sink BEFORE the run: a line emitted through the
    // facade while the learner records or drives has a live subscriber.
    let _ = sink();
    let dir = common::TestDir::new("profile-learning-canary");
    let spy = Arc::new(SpySink::default());
    let gateway = SpyGateway::failing();
    let (learning, prompts, _writes) = build_learner(dir.path(), spy.clone(), gateway.clone(), 1);

    // Both the recording path and the failing round run.
    let outcome = learning
        .record(
            &params(Some("p-canary"), CANARY_PROMPT),
            Some(TEST_IDENTITY),
        )
        .await;
    assert!(
        matches!(outcome, RecordOutcome::Recorded { .. }),
        "{outcome:?}"
    );
    let selected = prompts
        .get_prompts_for_user_learning(10, TEST_IDENTITY)
        .await
        .expect("select the sole canary row");
    assert_eq!(selected.len(), 1, "one selected canary row");
    assert_eq!(selected[0].content, CANARY_PROMPT);
    assert!(learning.arm("session-1", 0));
    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(
        gateway.calls(),
        1,
        "the failing gateway handled the round once"
    );
    assert_eq!(
        gateway.canary_calls(),
        1,
        "the failing gateway received the selected canary row"
    );
    assert_eq!(tick.failed, 1, "the provider fault is typed, not a panic");

    // (1) The positive control proves the facade → layer → file route is live
    // and writes synchronously, so the absence below is evidence.
    mem_core::logging::log("canary-control", None);
    let text = sink_text();
    assert!(
        text.contains("canary-control"),
        "the control line must land in the sink file before the absence is read"
    );

    // (2) The prompt body appears on no channel.
    assert!(
        !text.contains(CANARY_PROMPT),
        "the prompt body must never reach the log file"
    );
    assert!(spy.emitted() >= 1, "the learner reports through the sink");
    assert!(
        !spy.all_text().contains(CANARY_PROMPT),
        "no spy event may carry the prompt body"
    );
}

/// Issue 174: the resolved identity is storage, never diagnostics. The
/// existing canary covers the prompt BODY; this one covers the identity on
/// every channel the learner can reach — the dynamic spy sink AND the process
/// `LogSink` file, with a positive control proving the file route is live.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_learning_identity_never_enters_any_log_channel() {
    const CANARY_IDENTITY: &str = "canary-identity@example.invalid";

    let _ = sink();
    let dir = common::TestDir::new("profile-learning-identity-canary");
    let spy = Arc::new(SpySink::default());
    let (learning, prompts, _writes) =
        build_learner(dir.path(), spy.clone(), SpyGateway::failing(), 1);

    let outcome = learning
        .record(
            &params(Some("p-identity-canary"), "a canary turn"),
            Some(CANARY_IDENTITY),
        )
        .await;
    assert!(
        matches!(outcome, RecordOutcome::Recorded { .. }),
        "{outcome:?}"
    );
    // Storage is the ONE place the identity belongs.
    assert_eq!(
        prompts
            .get_prompts_for_user_learning(10, CANARY_IDENTITY)
            .await
            .expect("select by the canary identity")
            .len(),
        1,
        "the identity must reach the row — absence below is not absence everywhere"
    );

    assert!(learning.arm("session-1", 0));
    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(tick.failed, 1, "the provider fault is typed, not a panic");

    mem_core::logging::log("identity-canary-control", None);
    let text = sink_text();
    assert!(
        text.contains("identity-canary-control"),
        "the control line must land in the sink file before the absence is read"
    );
    assert!(
        !text.contains(CANARY_IDENTITY),
        "the identity must never reach the log file"
    );
    assert!(spy.emitted() >= 1, "the learner reports through the sink");
    assert!(
        !spy.all_text().contains(CANARY_IDENTITY),
        "no event detail may carry the identity"
    );
}

// ---------------------------------------------------------------------------
// The static half of the identity canary: a literal-aware source scan
// ---------------------------------------------------------------------------

const SRC: &str = include_str!("../src/profile_learning.rs");
const FORBIDDEN: [&str; 6] = [
    "tracing::",
    "structured_stderr",
    "mem_core::logging",
    "println!",
    "eprintln!",
    "dbg!",
];

/// Length of the char literal starting at `at` (`at` is the opening `'`), or
/// `None` when this `'` is a lifetime tick rather than a literal.
fn char_literal_len(src: &[char], at: usize) -> Option<usize> {
    let mut j = at + 1;
    if src.get(j) == Some(&'\\') {
        j += 1;
        if src.get(j) == Some(&'u') && src.get(j + 1) == Some(&'{') {
            j += 2;
            while j < src.len() && src[j] != '}' {
                j += 1;
            }
            j += 1;
        } else {
            j += 1;
        }
    } else {
        j += 1;
    }
    (src.get(j) == Some(&'\'')).then_some(j + 1 - at)
}

/// The source with comments dropped and literal CONTENTS blanked (quotes
/// kept, byte offsets stable), so a token may appear in prose but never hide
/// behind a string or sit inside one.
fn code_only(text: &str) -> String {
    let src: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            '/' if src.get(i + 1) == Some(&'/') => {
                while i < src.len() && src[i] != '\n' {
                    i += 1;
                }
            }
            '/' if src.get(i + 1) == Some(&'*') => {
                let mut depth = 1usize;
                i += 2;
                while i < src.len() && depth > 0 {
                    if src[i] == '/' && src.get(i + 1) == Some(&'*') {
                        depth += 1;
                        i += 2;
                    } else if src[i] == '*' && src.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            '"' => {
                out.push('"');
                i += 1;
                while i < src.len() {
                    if src[i] == '\\' {
                        out.push(' ');
                        out.push(' ');
                        i += 2;
                    } else if src[i] == '"' {
                        out.push('"');
                        i += 1;
                        break;
                    } else {
                        out.push(' ');
                        i += 1;
                    }
                }
            }
            '\'' => match char_literal_len(&src, i) {
                Some(len) => {
                    out.push('\'');
                    for _ in 1..len - 1 {
                        out.push(' ');
                    }
                    out.push('\'');
                    i += len;
                }
                None => {
                    out.push('\'');
                    i += 1;
                }
            },
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn forbidden_hits(text: &str) -> Vec<&'static str> {
    let code = code_only(text);
    FORBIDDEN
        .iter()
        .copied()
        .filter(|token| code.contains(token))
        .collect()
}

/// Issue 174 (r4): the scan must be literal- and comment-aware — a line-prefix
/// stripper hides a real call behind a `//` in a URL literal, and a raw
/// `contains` reds on the module doc. All eight cases run in one test.
#[test]
fn test_identity_scan_strips_comments_but_reds_on_code() {
    // (a) the real file is clean.
    assert_eq!(forbidden_hits(SRC), Vec::<&str>::new());
    // (b) the stripping is load-bearing: the module doc names the tokens.
    assert!(SRC.contains("tracing::") && SRC.contains("structured_stderr"));
    // (c) a leading-comment mention stays green.
    assert!(forbidden_hits("//! no tracing:: here").is_empty());
    assert!(forbidden_hits("/// docs: no structured_stderr").is_empty());
    // (d) plain code reds.
    assert_eq!(
        forbidden_hits("fn f() { tracing::info!(\"x\"); }"),
        vec!["tracing::"]
    );
    // (e) THE ADVERSARY: a literal before the call must not hide it.
    assert!(forbidden_hits("let u = \"http://x\"; tracing::info!(\"y\");").contains(&"tracing::"));
    // (f) literal contents are blanked, so a message naming a token stays green.
    assert!(forbidden_hits("let s = \"tracing::\";").is_empty());
    // (g) char literal vs lifetime, and a macro inside code after a char.
    assert!(forbidden_hits("let c = '/'; // dbg!\n").is_empty());
    assert!(forbidden_hits("let r = 'a'; eprintln!(\"x\");").contains(&"eprintln!"));
    // (h) no multi-hash raw string in the scanned file: the scanner's
    // documented gap stays loud the day one appears.
    assert!(
        !SRC.contains("r#\"") && !SRC.contains("br#\""),
        "extend the scanner before adding r#…"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_round_failures_are_typed_not_panics() {
    let dir = common::TestDir::new("profile-learning-typed");
    let sink = Arc::new(SpySink::default());
    let (learning, prompts, writes) =
        build_learner(dir.path(), sink.clone(), SpyGateway::failing(), 1);
    prompts
        .save_prompt(
            "session-1",
            "message-1",
            "/workspace",
            "a real request about the parser",
            Some(TEST_IDENTITY),
        )
        .await
        .expect("seed the identity");
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning(TEST_IDENTITY)
            .await
            .expect("count the seeded row"),
        1
    );

    assert!(learning.arm("session-1", 0));
    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(tick.due, 1);
    assert_eq!(tick.failed, 1, "a provider fault is a typed failure");
    assert_eq!(tick.completed, 0);
    assert_eq!(
        writes.writes.load(Ordering::Acquire),
        0,
        "nothing is written"
    );
    assert_eq!(sink.count("profile.learning_round_failed"), 1);
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_round_failure_event_carries_the_closed_reason_token() {
    // Two faults, two variants, two tokens: a hardcoded literal cannot satisfy
    // both rows, so this is a test of `failure_reason()`, not of the event shape.
    for (gateway, expected) in [
        (SpyGateway::failing(), "analysis"),
        (SpyGateway::invalid_json(), "json"),
    ] {
        let dir = common::TestDir::new("profile-learning-reason");
        let sink = Arc::new(SpySink::default());
        let (learning, prompts, _writes) = build_learner(dir.path(), sink.clone(), gateway, 1);
        prompts
            .save_prompt(
                "session-1",
                "message-1",
                "/workspace",
                "a real request about the parser",
                Some(TEST_IDENTITY),
            )
            .await
            .expect("seed the identity");
        assert_eq!(
            prompts
                .count_unanalyzed_for_user_learning(TEST_IDENTITY)
                .await
                .expect("count the seeded row"),
            1
        );
        assert!(learning.arm("session-1", 0));
        let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
        assert_eq!(tick.failed, 1, "{expected}");
        assert_eq!(sink.count("profile.learning_round_failed"), 1);
        assert_eq!(
            sink.detail("profile.learning_round_failed"),
            Some(json!({"kind": "round", "reason": expected})),
            "the event is exactly two fields with the closed token"
        );
        assert!(
            mem_profile::error::failure_reason::ALL.contains(&expected),
            "{expected} is not in the closed set"
        );
        assert!(
            !sink.all_text().contains("provider fault"),
            "the provider message never enters the event"
        );
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_analysis_failure_event_carries_provider_and_kind_only() {
    // Three accepting heads, each with a tail that must never be logged.
    for (message, provider, kind, tail_words) in [
        (
            "openai-chat timeout: timed out after 60000ms",
            "openai-chat",
            "timeout",
            ["timed out", "60000"].as_slice(),
        ),
        (
            "opencode-host http-status: upstream said 502",
            "opencode-host",
            "http-status",
            ["upstream said"].as_slice(),
        ),
        (
            "openai-chat timeout: POST http://10.90.11.16:4000/v1 timed out",
            "openai-chat",
            "timeout",
            ["10.90.11.16", "/v1", "timed out"].as_slice(),
        ),
    ] {
        let dir = common::TestDir::new("profile-learning-provider-kind");
        let sink = Arc::new(SpySink::default());
        let (learning, prompts, _writes) = build_learner(
            dir.path(),
            sink.clone(),
            SpyGateway::failing_with(message),
            1,
        );
        prompts
            .save_prompt(
                "session-1",
                "message-1",
                "/workspace",
                "a real request about the parser",
                Some(TEST_IDENTITY),
            )
            .await
            .expect("seed the identity");
        assert!(learning.arm("session-1", 0));
        let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
        assert_eq!(tick.failed, 1, "{provider}");
        assert_eq!(
            sink.detail("profile.learning_round_failed"),
            Some(json!({
                "kind": "round",
                "reason": "analysis",
                "provider": provider,
                "provider_kind": kind,
            })),
            "the head names the arm and the class, and nothing else: {message}"
        );
        for word in tail_words {
            assert!(
                !sink.all_text().contains(word),
                "the tail word {word:?} never enters an event"
            );
        }
    }

    // Two rejecting heads: an uppercase label and a 25-char token.
    for (message, forbidden) in [
        ("OpenAI-Chat timeout: /home/vaz/secret", "secret"),
        ("abcdefghijklmnopqrstuvwxy timeout: boom", "boom"),
    ] {
        let dir = common::TestDir::new("profile-learning-provider-kind-reject");
        let sink = Arc::new(SpySink::default());
        let (learning, prompts, _writes) = build_learner(
            dir.path(),
            sink.clone(),
            SpyGateway::failing_with(message),
            1,
        );
        prompts
            .save_prompt(
                "session-1",
                "message-1",
                "/workspace",
                "a real request about the parser",
                Some(TEST_IDENTITY),
            )
            .await
            .expect("seed the identity");
        assert!(learning.arm("session-1", 0));
        let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
        assert_eq!(tick.failed, 1);
        assert_eq!(
            sink.detail("profile.learning_round_failed"),
            Some(json!({"kind": "round", "reason": "analysis"})),
            "a head outside the token gate adds no fields: {message}"
        );
        assert!(
            !sink.all_text().contains(forbidden),
            "no message text reaches an event: {message}"
        );
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_payload_failure_event_carries_error_count_and_first_field_path() {
    // Two structural payload faults, two `(errors, first)` pairs: a hardcoded
    // pair cannot satisfy both, and the full validation message never reaches
    // the sink. Item-level faults no longer fail the round (issue 179): the
    // salve refuses them alone and the round completes.
    for (gateway, expected_errors, expected_first) in [
        (SpyGateway::schema_incomplete(), 1, "preferences"),
        (SpyGateway::null_member(), 1, "Field"),
    ] {
        let dir = common::TestDir::new("profile-learning-payload-detail");
        let sink = Arc::new(SpySink::default());
        let (learning, prompts, _writes) = build_learner(dir.path(), sink.clone(), gateway, 1);
        prompts
            .save_prompt(
                "session-1",
                "message-1",
                "/workspace",
                "a real request about the parser",
                Some(TEST_IDENTITY),
            )
            .await
            .expect("seed the identity");
        assert!(learning.arm("session-1", 0));
        let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
        assert_eq!(tick.failed, 1, "{expected_first}");
        assert_eq!(sink.count("profile.learning_round_failed"), 1);
        assert_eq!(
            sink.detail("profile.learning_round_failed"),
            Some(json!({
                "kind": "round",
                "reason": "payload",
                "errors": expected_errors,
                "first": expected_first,
            })),
            "the detail carries the count and the leading field path only"
        );
        assert!(
            !sink.all_text().contains("must be an array")
                && !sink.all_text().contains("null or undefined"),
            "the full validation message never enters the event"
        );
    }
}

#[mem_store::tokio::test(
    flavor = "multi_thread",
    worker_threads = 2,
    crate = "mem_store::tokio"
)]
async fn test_shutdown_flag_stops_run_due_between_rounds() {
    let dir = common::TestDir::new("profile-learning-shutdown");
    let sink = Arc::new(SpySink::default());
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gateway = SpyGateway::parked(entered.clone(), release.clone());
    let (learning, prompts, _writes) = build_learner(dir.path(), sink, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-1",
            "message-a",
            "/a",
            "alpha",
            Some("a@example.com"),
        )
        .await
        .expect("seed identity a");
    prompts
        .save_prompt(
            "session-2",
            "message-b",
            "/b",
            "beta",
            Some("b@example.com"),
        )
        .await
        .expect("seed identity b");
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning("a@example.com")
            .await
            .expect("count a"),
        1
    );
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning("b@example.com")
            .await
            .expect("count b"),
        1
    );
    assert!(learning.arm("session-1", 0));
    assert!(learning.arm("session-2", 0));

    let shutdown = Arc::new(AtomicBool::new(false));
    let mut drive = tokio::spawn({
        let learning = learning.clone();
        let shutdown = shutdown.clone();
        async move { learning.run_due(10_000, &shutdown).await }
    });
    if tokio::time::timeout(HANG_GUARD, entered.notified())
        .await
        .is_err()
    {
        drive.abort();
        let _ = drive.await;
        panic!("T6/T8: provider entry timed out");
    }
    shutdown.store(true, Ordering::SeqCst);
    release.notify_one();
    let tick = match tokio::time::timeout(HANG_GUARD, &mut drive).await {
        Ok(joined) => joined.expect("the drive returns"),
        Err(_) => {
            drive.abort();
            let _ = drive.await;
            panic!("T6/T8: join timed out after release");
        }
    };

    assert_eq!(tick.due, 2, "both arms were due");
    assert_eq!(gateway.calls(), 1, "the second round never starts");
    assert_eq!(tick.outcomes.len(), 1, "only the in-flight round ran");
}

// ---------------------------------------------------------------------------
// Multi-identity round (r21: T1, T2, T13)
// ---------------------------------------------------------------------------

/// T1: each eligible identity consumes its own row and writes its own profile.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_two_identities_one_tick_each_round_absorbs_only_its_identity() {
    let dir = common::TestDir::new("profile-learning-two-identities");
    let sink = Arc::new(SpySink::default());
    let gateway = SpyGateway::marking();
    let (learning, prompts, writer) = build_learner(dir.path(), sink, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-a",
            "message-a",
            "/a",
            "alpha prompt",
            Some("a@example.com"),
        )
        .await
        .expect("seed identity a");
    prompts
        .save_prompt(
            "session-b",
            "message-b",
            "/b",
            "beta prompt",
            Some("b@example.com"),
        )
        .await
        .expect("seed identity b");
    assert!(learning.arm("session-a", 0));
    assert!(learning.arm("session-b", 0));

    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning("a@example.com")
            .await
            .expect("count a"),
        0,
        "identity a consumed its row"
    );
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning("b@example.com")
            .await
            .expect("count b"),
        0,
        "identity b consumed its row"
    );
    assert_eq!(tick.completed, 2);
    assert_eq!(tick.failed, 0);
    assert_eq!(tick.outcomes.len(), 2);
    assert_eq!(
        tick.outcomes
            .iter()
            .filter(|o| matches!(o, LearningOutcome::Completed { prompts: 1, .. }))
            .count(),
        2,
        "two Completed outcomes"
    );
    let mut created = writer.created.lock().expect("created lock").clone();
    created.sort();
    assert_eq!(
        created,
        vec![
            (
                "a@example.com".to_owned(),
                Some("profile-marker-alpha".to_owned())
            ),
            (
                "b@example.com".to_owned(),
                Some("profile-marker-beta".to_owned())
            ),
        ],
        "each writer key receives the marker of its own prompt"
    );
}

/// T2: several due Learn arms for one identity share one identity round.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_three_armed_sessions_one_identity_run_one_round() {
    let dir = common::TestDir::new("profile-learning-three-arms");
    let sink = Arc::new(SpySink::default());
    let gateway = SpyGateway::counting();
    let (learning, prompts, _writer) = build_learner(dir.path(), sink, gateway, 1);
    for n in 1..=3 {
        prompts
            .save_prompt(
                &format!("session-{n}"),
                &format!("message-{n}"),
                "/w",
                &format!("request {n}"),
                Some("a@example.com"),
            )
            .await
            .expect("seed one row per session");
        assert!(learning.arm(&format!("session-{n}"), 0));
    }

    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(tick.due, 3, "three due arms");
    assert_eq!(
        tick.outcomes.len(),
        1,
        "one identity round for the shared identity"
    );
}

/// T13: the sentinel identity never reaches an otherwise ready round.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_run_due_never_runs_a_round_for_the_unknown_identity() {
    let dir = common::TestDir::new("profile-learning-sentinel-tick");
    let sink = Arc::new(SpySink::default());
    let gateway = SpyGateway::counting();
    let (learning, prompts, _writer) = build_learner(dir.path(), sink, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-a",
            "message-a",
            "/a",
            "alpha prompt",
            Some("a@example.com"),
        )
        .await
        .expect("seed identity a");
    prompts
        .save_prompt(
            "session-u",
            "message-u",
            "/u",
            "unknown-scope prompt",
            Some(UNKNOWN_USER_ID),
        )
        .await
        .expect("seed the unknown row");
    assert!(learning.arm("session-a", 0));
    assert!(learning.arm("session-u", 0));

    let _tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(gateway.calls(), 1, "one provider call, for identity a only");
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning("a@example.com")
            .await
            .expect("count a"),
        0,
        "identity a drained"
    );
    assert_eq!(
        prompts
            .count_unanalyzed_for_user_learning(UNKNOWN_USER_ID)
            .await
            .expect("count unknown"),
        1,
        "the unknown row stays pending"
    );
}

/// Issue 196: a tick's accepted/dropped counts sum across its completed
/// rounds (alpha 2 accepted / 1 dropped, beta 1 accepted / 2 dropped ⇒ 3/3).
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_run_due_tick_sums_accepted_and_dropped_over_completed_rounds() {
    let dir = common::TestDir::new("profile-learning-tick-counts");
    let sink = Arc::new(SpySink::default());
    let gateway = SpyGateway::mixed_counts();
    let (learning, prompts, _writer) = build_learner(dir.path(), sink, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-a",
            "message-a",
            "/a",
            "counts-alpha prompt",
            Some("a@example.com"),
        )
        .await
        .expect("seed identity a");
    prompts
        .save_prompt(
            "session-b",
            "message-b",
            "/b",
            "counts-beta prompt",
            Some("b@example.com"),
        )
        .await
        .expect("seed identity b");
    assert!(learning.arm("session-a", 0));
    assert!(learning.arm("session-b", 0));

    let tick = learning.run_due(10_000, &NEVER_SHUTDOWN).await;
    assert_eq!(tick.due, 2, "both arms are due");
    assert_eq!(tick.completed, 2, "both rounds completed");
    assert_eq!(tick.failed, 0);
    assert_eq!(
        tick.accepted, 3,
        "alpha's 2 accepted and beta's 1 accepted sum across the tick"
    );
    assert_eq!(
        tick.dropped, 3,
        "alpha's 1 dropped and beta's 2 dropped sum across the tick"
    );
}

/// Issue 196: the spawned tick logs the tick's accepted/dropped counts and
/// never the model's item text.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_learning_tick_log_carries_accepted_and_dropped_counts() {
    let _ = sink();
    let dir = common::TestDir::new("profile-learning-tick-log-counts");
    let spy = Arc::new(SpySink::default());
    let gateway = SpyGateway::two_patterns_one_invalid();
    let (learning, prompts, _writer) = build_learner(dir.path(), spy, gateway.clone(), 1);
    prompts
        .save_prompt(
            "session-1",
            "message-1",
            "/workspace",
            "one prompt for the tick log",
            Some("counts@example.com"),
        )
        .await
        .expect("seed the armed prompt");
    assert!(learning.arm("session-1", 0));

    // The engine's tick task, not a direct `run_due` call, is what logs.
    let engine = Engine::new(EngineConfig::default());
    let control = "learning-tick-log-counts-control-196";
    mem_core::logging::log(control, None);
    spawn_profile_learning_tick(&engine, learning.clone());

    let deadline = Instant::now() + HANG_GUARD;
    let detail = loop {
        let text = sink_text();
        if let Some((_, after)) = text.split_once(control)
            && let Some((_, payload)) = after.split_once("profile.learning_tick: ")
        {
            let line = payload.lines().next().unwrap_or_default();
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(line) {
                break parsed;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the tick log line never landed within the hang guard"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    assert_eq!(detail["due"], 1);
    assert_eq!(detail["completed"], 1);
    assert_eq!(detail["failed"], 0);
    assert_eq!(detail["accepted"], 2, "two valid patterns accepted");
    assert_eq!(detail["dropped"], 1, "one out-of-range preference dropped");

    let after_control = sink_text()
        .split_once(control)
        .map(|(_, rest)| rest.to_string())
        .unwrap_or_default();
    assert!(
        after_control.contains("profile.learning_tick: "),
        "the positive control line and the tick line are in the same file"
    );
    assert!(
        !after_control.contains(CANARY_ITEM),
        "no reply model text reaches the log file"
    );

    engine.shutdown_flag().store(true, Ordering::SeqCst);
    let started = Instant::now();
    while engine.live_tasks().load(Ordering::SeqCst) != 0 {
        assert!(
            started.elapsed() < HANG_GUARD,
            "the tracked tick task exits after the shutdown flag"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

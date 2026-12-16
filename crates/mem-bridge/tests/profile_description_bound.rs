//! Issue 179 — the profile description bound, round side (Fix B).
//!
//! Every test runs the real `LearningRound` over a real `ProfileStore`, real
//! `UserPromptManager`, real `LearningLock` and the real `ProfileWriterAdapter`.
//! The over-bound row is seeded through `ProfileStore::import_profile` — the
//! verbatim (portability) writer, i.e. exactly how a legacy row exists without
//! `clean_data` ever seeing it.
//!
//! The gateway captures every `AnalysisContext::user_prompt` it receives (the
//! string `ProviderAnalysisGateway` hands the transport as the chat message)
//! and answers with a payload whose single workflow description is the first
//! description parsed out of the prompt's `## Existing Workflows` block — the
//! measured model behaviour of reporting an existing workflow.
//!
//! Tests:
//! - `test_the_learning_prompt_never_embeds_an_over_bound_description` (row 7)
//! - `test_a_multibyte_workflow_description_is_bounded_in_the_prompt` (row 8)
//! - `test_a_round_over_the_live_shape_completes_and_heals_the_stored_row` (row 9)
//! - `test_every_description_over_bound_leaves_no_unbounded_section` (row 10)
//! - `test_a_profile_of_short_items_still_builds_a_prompt` (row 11)

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mem_profile::learning_lock::{LearningLock, LearningLockOptions};
use mem_profile::learning_service::{
    AnalysisContext, AnalysisError, AnalysisGateway, LearningOutcome, LearningRound,
    ProfileWriterAdapter, PromptLedgerAdapter,
};
use mem_profile::profile_store::{Profile, ProfileConfig, ProfileData, ProfileItem, ProfileStore};
use mem_profile::prompt::UserPromptManager;
use mem_profile::validation::TRAIT_MAX_CHARS;
use mem_store::db::BoxFuture;

const IDENTITY: &str = "probe@example.com";
const PROMPT: &str = "please fix the parser";

fn item(description: String) -> ProfileItem {
    ProfileItem {
        description,
        ..Default::default()
    }
}

fn empty_payload() -> String {
    r#"{"preferences":[],"patterns":[],"workflows":[]}"#.to_string()
}

/// The workflow descriptions rendered in the prompt's `## Existing Workflows`
/// block, in order. Empty when the block is absent.
fn existing_workflows(prompt: &str) -> Vec<String> {
    let Some(rest) = prompt.split("## Existing Workflows\n").nth(1) else {
        return Vec::new();
    };
    let mut descriptions = Vec::new();
    for line in rest.lines() {
        if line.starts_with("## ") {
            break;
        }
        let Some((number, text)) = line.trim().split_once(". ") else {
            continue;
        };
        if number.is_empty() || !number.chars().all(|character| character.is_ascii_digit()) {
            continue;
        }
        let description = match text.find(" (freq ") {
            Some(end) => &text[..end],
            None => text,
        };
        descriptions.push(description.to_string());
    }
    descriptions
}

/// Echoes the first existing-workflow description back as a new workflow.
struct EchoGateway {
    prompts: Mutex<Vec<String>>,
    calls: AtomicUsize,
    observed: Mutex<Vec<String>>,
}

impl EchoGateway {
    fn new() -> Self {
        Self {
            prompts: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            observed: Mutex::new(Vec::new()),
        }
    }

    fn last_prompt(&self) -> String {
        self.prompts
            .lock()
            .expect("prompt lock")
            .last()
            .cloned()
            .expect("the gateway received one prompt")
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    fn observed_workflows(&self) -> Vec<String> {
        self.observed.lock().expect("observed lock").clone()
    }
}

impl AnalysisGateway for EchoGateway {
    fn native_complete<'a>(
        &'a self,
        context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.prompts
            .lock()
            .expect("prompt lock")
            .push(context.user_prompt.clone());
        let extracted = existing_workflows(&context.user_prompt);
        if let Some(first) = extracted.first() {
            self.observed
                .lock()
                .expect("observed lock")
                .push(first.clone());
        }
        let reply = match extracted.first() {
            Some(description) => serde_json::json!({
                "preferences": [],
                "patterns": [],
                "workflows": [{
                    "description": description,
                    "steps": ["one", "two", "three"]
                }]
            })
            .to_string(),
            None => empty_payload(),
        };
        Box::pin(async move { Ok(reply) })
    }

    fn external_complete<'a>(
        &'a self,
        _context: &'a AnalysisContext,
    ) -> BoxFuture<'a, Result<String, AnalysisError>> {
        Box::pin(async { Ok(empty_payload()) })
    }

    fn external_configured(&self) -> bool {
        false
    }
}

struct Harness {
    dir: common::TestDir,
    store: Arc<ProfileStore>,
    prompts: Arc<UserPromptManager>,
    gateway: Arc<EchoGateway>,
}

impl Harness {
    /// Imports `profile_data` verbatim and saves one pending prompt.
    async fn new(prefix: &str, profile_data: &ProfileData) -> Self {
        let dir = common::TestDir::new(prefix);
        let store = Arc::new(ProfileStore::new(
            dir.path().to_path_buf(),
            common::store_config(dir.path().to_path_buf()),
            ProfileConfig::default(),
        ));
        let imported = Profile {
            id: "profile-1".to_string(),
            user_id: IDENTITY.to_string(),
            display_name: "Probe".to_string(),
            user_name: "probe".to_string(),
            user_email: IDENTITY.to_string(),
            profile_data: serde_json::to_string(profile_data).expect("serialize the seeded row"),
            version: 1,
            created_at: 1,
            last_analyzed_at: 1,
            total_prompts_analyzed: 0,
            is_active: true,
        };
        assert!(
            store
                .import_profile(imported)
                .await
                .expect("import the seeded row"),
            "the verbatim seed lands"
        );

        let prompts = Arc::new(UserPromptManager::new(
            dir.path().to_path_buf(),
            common::store_config(dir.path().to_path_buf()),
            3,
        ));
        prompts
            .save_prompt(
                "session-1",
                "message-1",
                "/workspace",
                PROMPT,
                Some(IDENTITY),
            )
            .await
            .expect("save one pending prompt");

        Self {
            dir,
            store,
            prompts,
            gateway: Arc::new(EchoGateway::new()),
        }
    }

    async fn run(&self) -> Result<LearningOutcome, mem_profile::ProfileError> {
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
            1,
        );
        round.run(0, IDENTITY).await
    }

    async fn stored(&self) -> ProfileData {
        let profile = self
            .store
            .get_active_profile(IDENTITY)
            .await
            .expect("read the active profile")
            .expect("an active profile row exists");
        serde_json::from_str(&profile.profile_data).expect("the stored row parses")
    }
}

fn completed(prompts: usize, accepted: usize, dropped: usize) -> LearningOutcome {
    LearningOutcome::Completed {
        prompts,
        accepted,
        dropped,
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_the_learning_prompt_never_embeds_an_over_bound_description() {
    let over_bound = "x".repeat(TRAIT_MAX_CHARS + 9);
    let harness = Harness::new(
        "pd-bound-prompt",
        &ProfileData {
            workflows: vec![item(over_bound)],
            ..Default::default()
        },
    )
    .await;

    let outcome = harness.run().await.expect("the round completes");
    assert_eq!(
        outcome,
        completed(1, 1, 0),
        "the round completes on bounded text"
    );

    let prompt = harness.gateway.last_prompt();
    assert!(
        prompt.contains(&"x".repeat(TRAIT_MAX_CHARS)),
        "the prompt carries the bounded description"
    );
    assert!(
        !prompt.contains(&"x".repeat(TRAIT_MAX_CHARS + 1)),
        "the prompt never embeds an over-bound description"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_a_multibyte_workflow_description_is_bounded_in_the_prompt() {
    let fixture_a = "字".repeat(600);
    let fixture_b = format!("{}{}{}", "字".repeat(166), "ab", "x".repeat(400));
    assert_eq!(fixture_b.chars().count(), 568, "fixture B is 568 chars");
    let harness = Harness::new(
        "pd-bound-multibyte",
        &ProfileData {
            workflows: vec![item(fixture_a), item(fixture_b)],
            ..Default::default()
        },
    )
    .await;

    let outcome = harness
        .run()
        .await
        .expect("the prompt builds without panicking");
    assert_eq!(outcome, completed(1, 1, 0));

    let prompt = harness.gateway.last_prompt();
    let lines = existing_workflows(&prompt);
    assert_eq!(lines.len(), 2, "both bounded workflow lines are rendered");
    for line in &lines {
        assert_eq!(
            line.chars().count(),
            TRAIT_MAX_CHARS,
            "each workflow line is clamped by characters, never bytes"
        );
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_a_round_over_the_live_shape_completes_and_heals_the_stored_row() {
    let harness = Harness::new(
        "pd-bound-live-shape",
        &ProfileData {
            preferences: vec![item("x".repeat(TRAIT_MAX_CHARS + 9))],
            workflows: vec![item("w".repeat(TRAIT_MAX_CHARS + 9))],
            ..Default::default()
        },
    )
    .await;

    let outcome = harness.run().await.expect("the round completes");
    assert_eq!(
        outcome,
        completed(1, 1, 0),
        "the echoed row is bounded and valid"
    );
    assert_eq!(harness.gateway.calls(), 1, "one native analysis per round");
    assert!(
        harness
            .gateway
            .observed_workflows()
            .first()
            .is_some_and(|description| !description.is_empty()),
        "the echo extractor yielded text before the reply was used"
    );

    let parsed = harness.stored().await;
    assert_eq!(parsed.preferences.len(), 1, "the preference item survived");
    assert_eq!(parsed.workflows.len(), 1, "the workflow item survived");
    assert_eq!(
        parsed.preferences[0].description.chars().count(),
        TRAIT_MAX_CHARS,
        "the stored preference is healed to the bound"
    );
    assert_eq!(
        parsed.workflows[0].description.chars().count(),
        TRAIT_MAX_CHARS,
        "the stored workflow is healed to the bound"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_every_description_over_bound_leaves_no_unbounded_section() {
    let workflows: Vec<ProfileItem> = (0..3)
        .map(|index| item(format!("wf{index}-{}", "x".repeat(TRAIT_MAX_CHARS - 4 + 9))))
        .collect();
    let harness = Harness::new(
        "pd-bound-all-over",
        &ProfileData {
            preferences: vec![
                item("ab".to_string()),
                item("cd".to_string()),
                item("ef".to_string()),
            ],
            workflows,
            ..Default::default()
        },
    )
    .await;

    let outcome = harness.run().await.expect("the round completes");
    assert_eq!(outcome, completed(1, 1, 0));

    let prompt = harness.gateway.last_prompt();
    let lines = existing_workflows(&prompt);
    assert_eq!(
        lines.len(),
        3,
        "one bounded line per item — no section cleared"
    );
    for line in &lines {
        assert_eq!(line.chars().count(), TRAIT_MAX_CHARS);
    }
    assert!(
        prompt.contains("Preferences: 3"),
        "the short preferences survive the write clamp and are counted"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_a_profile_of_short_items_still_builds_a_prompt() {
    let harness = Harness::new(
        "pd-bound-short",
        &ProfileData {
            workflows: vec![
                item("ab".to_string()),
                item("cd".to_string()),
                item("ef".to_string()),
            ],
            ..Default::default()
        },
    )
    .await;

    let outcome = harness.run().await.expect("the round completes");
    assert_eq!(outcome, completed(1, 0, 1));

    let prompt = harness.gateway.last_prompt();
    assert_eq!(
        existing_workflows(&prompt),
        vec!["ab".to_string(), "cd".to_string(), "ef".to_string()],
        "short workflows are presentable and render verbatim"
    );
    assert!(prompt.contains("Workflows: 3"));
    assert!(
        prompt.contains("to update the user profile"),
        "a stored row still means update, never create"
    );
    assert!(!prompt.contains("to create the user profile"));
}

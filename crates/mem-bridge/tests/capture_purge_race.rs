//! Issue 188 — the tier-1 write barrier vs. the purge operation lock.
//!
//! The capture writer owns the cross-process operation lock across its
//! resolve/check/stamp/write/adopt span; the purge owns the same lock across
//! its legs. Whoever acquires first wins: a purge behind a capture answers
//! `Busy`, a capture behind a purge answers `Deferred`. Neither can report a
//! `remaining: 0` success over a surviving row. Every wait is timeout-bounded
//! so a capture that exits before the pause fails the test instead of hanging
//! the gate.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{FixedScopeResolver, TestDir, shard_manager};
use mem_bridge::capture::{
    CaptureSummaryInput, CaptureWriterDeps, PromptStampSource, Tier1WriteOutcome,
    write_capture_summary,
};
use mem_bridge::purge::{PURGE_OPERATION, PurgeError, PurgeRequest, purge_session};
use mem_embed::embedder::BoxFuture;
use mem_episodic::store::EpisodicStore;
use mem_profile::error::ProfileError;
use mem_store::operation_lock::{
    METADATA_DB_NAME, OPERATION_LOCK_FILE, acquire_turso_operation_lock, read_live_lock,
};
use mem_store::platform::SystemProcessProbe;

const PROJECT: &str = "project-a";
const SESSION: &str = "session-a";
const AGENT: &str = "agent-a";
const SCOPE_HASH: &str = "0123456789abcdef";
const CONTAINER_TAG: &str = "opencode_project_0123456789abcdef";

fn resolver() -> FixedScopeResolver {
    FixedScopeResolver::default()
}

fn request() -> PurgeRequest {
    PurgeRequest {
        project_id: PROJECT.to_string(),
        session_id: SESSION.to_string(),
        agent_id: AGENT.to_string(),
        vault_scopes: Vec::new(),
    }
}

fn scope() -> mem_bridge::project_scope::ResolvedProjectScope {
    mem_bridge::project_scope::apply_resolved_scope(PROJECT, CONTAINER_TAG, SCOPE_HASH)
        .expect("scope")
}

fn input() -> CaptureSummaryInput {
    CaptureSummaryInput {
        capture_id: "019a0000-0000-7f00-8000-000000000188".to_string(),
        session_id: SESSION.to_string(),
        summary: "the racing capture summary".to_string(),
        memory_type: "conversation".to_string(),
        tags: Vec::new(),
        prompt_id: Some("prompt-race".to_string()),
        source_prompt_created_at: None,
    }
}

/// A prompt-stamp source that parks the writer at `prompt_created_at` (after
/// the barrier is held, before the row is written) until the test releases it.
#[derive(Clone)]
struct PausedPromptStampSource {
    entered: Arc<mem_store::tokio::sync::Semaphore>,
    release: Arc<mem_store::tokio::sync::Semaphore>,
}

impl PromptStampSource for PausedPromptStampSource {
    fn prompt_created_at<'a>(
        &'a self,
        _prompt_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<i64>, ProfileError>> {
        Box::pin(async move {
            self.entered.add_permits(1);
            let _ = self.release.acquire().await;
            Ok(None)
        })
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn purge_refuses_while_a_capture_holds_the_barrier() {
    let dir = TestDir::new("m188-race-purge-busy");
    let store = Arc::new(EpisodicStore::new(
        dir.path().to_path_buf(),
        dir.store_config(),
    ));
    store.ready().await.expect("episodic ready");
    let shards = Arc::new(shard_manager(dir.store_config()));

    let entered = Arc::new(mem_store::tokio::sync::Semaphore::new(0));
    let release = Arc::new(mem_store::tokio::sync::Semaphore::new(0));
    let deps = CaptureWriterDeps {
        shards: Arc::clone(&shards),
        embedder: Arc::new(common::FakeEmbedder::with_vector(vec![0.1; 8])),
        prompt_stamps: Arc::new(PausedPromptStampSource {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    };
    let scope = scope();
    let input = input();
    let handle =
        mem_store::tokio::spawn(async move { write_capture_summary(&deps, &scope, &input).await });

    // The capture reaches `prompt_created_at` (barrier already held).
    let _permit = mem_store::tokio::time::timeout(Duration::from_secs(5), entered.acquire())
        .await
        .expect("the capture must reach prompt_created_at within 5s")
        .expect("the semaphore stays open");
    let state = read_live_lock(dir.path(), OPERATION_LOCK_FILE, &SystemProcessProbe)
        .expect("the capture holds a live operation lock");
    assert_eq!(state.pid, std::process::id(), "the lock is ours");

    // A purge that arrives now must answer Busy — never a `remaining: 0` Ok.
    let purge = mem_store::tokio::time::timeout(
        Duration::from_secs(5),
        purge_session(
            &store,
            None,
            None,
            &resolver(),
            &request(),
            Some(shards.as_ref()),
        ),
    )
    .await
    .expect("the purge must answer within 5s");
    assert!(
        matches!(purge, Err(PurgeError::Busy)),
        "a capture holding the barrier makes the purge Busy: {purge:?}"
    );

    // Let the capture finish its write, then the purge erases it.
    release.add_permits(1);
    let outcome = mem_store::tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("the capture must finish within 5s after release")
        .expect("join the capture")
        .expect("the capture result");
    assert_eq!(outcome, Tier1WriteOutcome::Written);

    let report = mem_store::tokio::time::timeout(
        Duration::from_secs(5),
        purge_session(
            &store,
            None,
            None,
            &resolver(),
            &request(),
            Some(shards.as_ref()),
        ),
    )
    .await
    .expect("the second purge must answer within 5s")
    .expect("the second purge");
    assert_eq!(report.memories.erased, 1, "the capture row is erased");
    assert_eq!(report.memories.remaining, 0);
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn capture_defers_while_a_purge_holds_the_operation_lock() {
    let dir = TestDir::new("m188-race-capture-defer");
    let shards = Arc::new(shard_manager(dir.store_config()));
    let lock =
        acquire_turso_operation_lock(dir.path(), Arc::new(SystemProcessProbe), PURGE_OPERATION)
            .expect("the test holds the purge operation lock");

    let deps = CaptureWriterDeps {
        shards: Arc::clone(&shards),
        embedder: Arc::new(common::FakeEmbedder::with_vector(vec![0.1; 8])),
        prompt_stamps: Arc::new(mem_bridge::capture::AbsentPromptStampSource),
    };
    let outcome = mem_store::tokio::time::timeout(
        Duration::from_secs(5),
        write_capture_summary(&deps, &scope(), &input()),
    )
    .await
    .expect("the deferral must answer within 5s");
    assert!(
        matches!(
            outcome,
            Err(mem_bridge::capture::CaptureWriterError::Deferred(_))
        ),
        "a purge holding the operation lock defers the capture: {outcome:?}"
    );
    assert!(
        !dir.path().join(METADATA_DB_NAME).exists(),
        "a deferred capture creates no shard and no metadata.db"
    );
    lock.release();
}

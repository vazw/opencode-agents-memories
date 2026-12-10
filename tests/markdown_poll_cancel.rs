//! The markdown poll's **cancel-flag** contract (issue 184, phase-2 last item).
//!
//! `src/main.rs`'s stop closure sets a flag and wakes the poll; the process-level
//! test (`tests/markdown_poll.rs`) cancels by EOF and never by the flag, so until
//! now nothing asserted that the flag alone stops the loop. These two rows do,
//! one per flag read in `spawn_poll` (`src/markdown_port.rs`):
//!
//! * `test_cancel_flag_is_observed_at_the_next_tick` — the loop-top read, with
//!   the loop parked in the `select!` and `wake` never notified.
//! * `test_cancel_during_a_pass_exits_without_the_tick` — the post-pass read,
//!   with the flag set while a pass is blocked inside `reindex`.
//!
//! Both run on a paused clock (`#[tokio::test(start_paused = true)]`, the root
//! package's dev-only `tokio/test-util`): the 60 s sleep cannot elapse until a
//! row advances it, so neither row can false-green from host scheduling. The
//! `wake` fast path is deliberately out of scope; no row calls `notify_one()`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use mem_web::api::dto::{MarkdownReconcileDto, MarkdownStatusDto};
use mem_web::api::ports::{MarkdownPort, MarkdownPortError};
use opencode_agents_memory::markdown_port::{MARKDOWN_POLL_INTERVAL_SECS, spawn_poll};
use tokio::sync::{Mutex, mpsc, oneshot};

/// The bound on "the poll task reached its exit", in scheduler yields, not
/// duration: a task parked on a tick that cannot arrive never reaches it.
const SETTLE_YIELDS: usize = 1024;

/// A `MarkdownPort` that counts passes and can hold one inside `reindex`.
///
/// The gate is a `tokio::sync::Mutex`, not `std`: it is held across
/// `receiver.await`, and a std guard across an await is a deadlock (the
/// `--all-targets` clippy gate allows `await_holding_lock`).
struct FakePort {
    passes: AtomicUsize,
    started: mpsc::UnboundedSender<usize>,
    gate: Mutex<Option<oneshot::Receiver<()>>>,
}

impl FakePort {
    fn new(gate: Option<oneshot::Receiver<()>>) -> (Arc<Self>, mpsc::UnboundedReceiver<usize>) {
        let (started, started_rx) = mpsc::unbounded_channel();
        let port = Arc::new(Self {
            passes: AtomicUsize::new(0),
            started,
            gate: Mutex::new(gate),
        });
        (port, started_rx)
    }

    fn passes(&self) -> usize {
        self.passes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MarkdownPort for FakePort {
    async fn status(&self, _container_tag: &str) -> Result<MarkdownStatusDto, MarkdownPortError> {
        Ok(MarkdownStatusDto {
            enabled: true,
            path: None,
            file_count: 0,
            indexed_count: 0,
            missing_count: 0,
            last_reconcile_at: None,
            watcher_active: false,
        })
    }

    async fn reindex(
        &self,
        _container_tag: &str,
        _confirm: Option<&str>,
    ) -> Result<MarkdownReconcileDto, MarkdownPortError> {
        let pass = self.passes.fetch_add(1, Ordering::SeqCst) + 1;
        // The row keeps its receiver for the whole body; a closed channel can
        // only mean the row already failed, and its own assert says so.
        let _ = self.started.send(pass);
        let gate = self.gate.lock().await.take();
        if let Some(gate) = gate {
            gate.await.expect("the row releases pass 1 exactly once");
        }
        Ok(MarkdownReconcileDto {
            scanned: 0,
            upserted: 0,
            unchanged: 0,
            deleted: 0,
            missing_on_disk: Vec::new(),
            errors: Vec::new(),
            confirmation: None,
            finished_at: 0,
        })
    }
}

/// Yields until the poll task is finished, or panics at the yield cap.
///
/// The cap is a bounded detector of "parked on a tick that cannot arrive", not
/// a duration: the paused clock never advances on its own.
async fn settle(handle: &tokio::task::JoinHandle<()>) {
    for _ in 0..SETTLE_YIELDS {
        if handle.is_finished() {
            return;
        }
        tokio::task::yield_now().await;
    }
    if handle.is_finished() {
        return;
    }
    panic!("the poll did not exit within 1024 scheduler yields");
}

/// TP-1: a poll parked in the `select!` observes the flag at the next tick and
/// runs no further pass. Kills the mutant that deletes the loop-top read.
#[tokio::test(start_paused = true)]
async fn test_cancel_flag_is_observed_at_the_next_tick() {
    let (port, mut started) = FakePort::new(None);
    let cancelled = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(tokio::sync::Notify::new());

    let handle = spawn_poll(
        port.clone(),
        "test-tag".to_string(),
        Arc::clone(&cancelled),
        Arc::clone(&wake),
    );

    assert_eq!(
        started.recv().await,
        Some(1),
        "the poll runs one pass immediately"
    );

    // No yield is needed before the flag is set. A current-thread runtime does
    // not preempt a running task, so after its `send` the poll task runs the
    // gate-`None`, uncontended `reindex` to completion, takes the post-pass
    // read and parks in the `select!` within the same poll; this row resumes
    // only once that poll returns `Pending`. Measured: with the two yields that
    // used to sit here deleted, the row reds 100/100 under M1 and stays green
    // 100/100 without it.
    assert!(
        !handle.is_finished(),
        "setup invariant: the flag is still false, so a finished poll can only mean it panicked or exited early"
    );

    cancelled.store(true, Ordering::SeqCst);
    // Never `wake.notify_one()`: the flag alone must stop the loop.
    tokio::time::advance(Duration::from_secs(MARKDOWN_POLL_INTERVAL_SECS)).await;

    settle(&handle).await;
    handle.await.expect("the poll exits cleanly");
    assert_eq!(
        port.passes(),
        1,
        "the flag is read at the tick: no pass runs after it"
    );
}

/// TP-2: a cancel observed after a pass exits without waiting for the tick.
/// Kills the mutant that deletes the post-pass read.
#[tokio::test(start_paused = true)]
async fn test_cancel_during_a_pass_exits_without_the_tick() {
    let (release, gate) = oneshot::channel();
    let (port, mut started) = FakePort::new(Some(gate));
    let cancelled = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(tokio::sync::Notify::new());

    let handle = spawn_poll(
        port.clone(),
        "test-tag".to_string(),
        Arc::clone(&cancelled),
        Arc::clone(&wake),
    );

    assert_eq!(
        started.recv().await,
        Some(1),
        "pass 1 is running and blocked inside reindex"
    );

    // Set the flag while the pass is in flight, then let it return. The
    // post-pass read must break the loop; nothing advances the paused clock,
    // so a loop that falls into the `select!` parks on a tick that cannot
    // arrive and `settle` reds. Never `wake.notify_one()`.
    cancelled.store(true, Ordering::SeqCst);
    release
        .send(())
        .expect("the row releases pass 1 exactly once");

    settle(&handle).await;
    handle.await.expect("the poll exits cleanly");
    assert_eq!(port.passes(), 1, "the cancel after pass 1 runs no pass 2");
}

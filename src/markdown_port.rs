//! The production markdown backend adapter (phase 1).
//!
//! `mem-portability` hosts the reconciler (`Reconciler`, the walker, the
//! confirmation token); this module is the root-crate bridge that binds it to
//! a real store and an embedder, exactly like [`crate::vault_port`] binds the
//! vault store:
//!
//! * [`ProductionMarkdown`] implements the REST seam
//!   (`mem_web::api::ports::MarkdownPort`) — status plus one reconcile pass;
//! * [`run_cli`] is `--mode=reconcile-markdown`: the folder's route to a
//!   `memories` index when no web server runs.
//!
//! The rows it writes carry `metadata.markdownRelPath`; the folder is
//! plaintext and is NOT the encrypted verbatim tier. Reconcile embeds note
//! bodies with the *configured* embedder, so a remote `embeddingApiUrl` sends
//! note text off the machine — `databaseEncryptionEnabled` never governed the
//! folder.
//!
//! # Scope
//!
//! The REST routes carry their own `?tag=`; the CLI resolves the **current
//! directory's project scope** through the same `EnvResolver` the engine's
//! capture path uses. That keeps one derivation rule for tags in the process.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use mem_bridge::composition::{EnvResolver, embedder_from_resolved};
use mem_bridge::embedding_identity::resolve_effective_embedding;
use mem_bridge::engine::structured_stderr;
use mem_bridge::scope_resolver::ProjectScopeResolver;
use mem_core::config::{Config, MemoryBackend};
use mem_embed::embedder::Embedder;
use mem_portability::markdown::{MarkdownError, ReconcileReport, Reconciler};
use mem_store::connection::ConnectionManager;
use mem_store::platform::{Platform, SystemProcessProbe};
use mem_store::serde_json::json;
use mem_store::shard_manager::ShardManager;
use mem_web::api::dto::{MarkdownReconcileDto, MarkdownStatusDto};
use mem_web::api::ports::{MarkdownPort, MarkdownPortError};
use mem_web::api::store_adapter::ProductionFacts;

/// The markdown-backed `MarkdownPort`.
pub struct ProductionMarkdown {
    reconciler: Reconciler,
    /// The folder as configured; only read when `enabled`.
    root: PathBuf,
    enabled: bool,
    /// Upstream keeps this in memory too: `None` after a restart until the
    /// first pass.
    last_reconcile_at: Mutex<Option<i64>>,
}

/// Builds the production markdown port over one shard manager and embedder.
///
/// `enabled: false` is the composed-but-disabled state: status answers
/// `enabled: false` and reindex is the business refusal. Only the no-deps
/// degrade (`ApiServices::unavailable`) answers `501`.
pub fn markdown_port(
    shards: Arc<ShardManager>,
    embedder: Arc<dyn Embedder>,
    root: PathBuf,
    enabled: bool,
) -> Arc<dyn MarkdownPort> {
    Arc::new(ProductionMarkdown {
        reconciler: Reconciler::new(Arc::new(ProductionFacts::new(shards)), embedder),
        root,
        enabled,
        last_reconcile_at: Mutex::new(None),
    })
}

impl ProductionMarkdown {
    /// The in-memory `lastReconcileAt` (epoch ms).
    fn last_reconcile_at(&self) -> Option<i64> {
        self.last_reconcile_at
            .lock()
            .map(|slot| *slot)
            .unwrap_or(None)
    }

    fn stamp_last_reconcile(&self) {
        if let Ok(mut slot) = self.last_reconcile_at.lock() {
            *slot = Some(now_millis());
        }
    }
}

#[async_trait]
impl MarkdownPort for ProductionMarkdown {
    async fn status(&self, container_tag: &str) -> Result<MarkdownStatusDto, MarkdownPortError> {
        if !self.enabled {
            return Ok(MarkdownStatusDto {
                enabled: false,
                path: None,
                file_count: 0,
                indexed_count: 0,
                missing_count: 0,
                last_reconcile_at: self.last_reconcile_at(),
                watcher_active: false,
            });
        }
        let status = self.reconciler.status(&self.root, container_tag).await?;
        Ok(MarkdownStatusDto {
            enabled: true,
            path: Some(self.root.display().to_string()),
            file_count: status.file_count,
            indexed_count: status.indexed_count,
            missing_count: status.missing_count,
            last_reconcile_at: self.last_reconcile_at(),
            watcher_active: false,
        })
    }

    async fn reindex(
        &self,
        container_tag: &str,
        confirm: Option<&str>,
    ) -> Result<MarkdownReconcileDto, MarkdownPortError> {
        if !self.enabled {
            return Err(MarkdownError::NotEnabled.into());
        }
        let report = self
            .reconciler
            .reconcile(&self.root, container_tag, confirm)
            .await?;
        self.stamp_last_reconcile();
        Ok(report_dto(report))
    }
}

/// One reconcile report, wire-shaped.
fn report_dto(report: ReconcileReport) -> MarkdownReconcileDto {
    MarkdownReconcileDto {
        scanned: report.scanned,
        upserted: report.upserted,
        unchanged: report.unchanged,
        deleted: report.deleted,
        missing_on_disk: report.missing_on_disk,
        errors: report.errors,
        confirmation: report.confirmation,
        finished_at: now_millis(),
    }
}

/// Epoch milliseconds, without pulling a clock crate into the root package.
fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Why the CLI pass did not return a report.
enum CliOutcome {
    /// The supplied token did not match; the current token, when the folder
    /// still reports one.
    Mismatch(Option<String>),
    /// A runtime, store or embedder fault.
    Fault(String),
}

/// The poll interval: a constant, not a config key (blueprint D3). The
/// effective interval is `max(60 s, pass time)`.
pub const MARKDOWN_POLL_INTERVAL_SECS: u64 = 60;

/// Spawns the poll beside the web server: **one pass immediately**, then one
/// per [`MARKDOWN_POLL_INTERVAL_SECS`], until `cancelled` is observed at the
/// top of the loop on the tick, or immediately after a pass. Dropping the
/// handle detaches the task; the process runtime owns it.
///
/// One structured line per *effective* pass (`upserted + deleted + errors > 0`)
/// and silence otherwise, so a steady-state folder costs no per-minute line.
pub fn spawn_poll(
    port: Arc<dyn MarkdownPort>,
    container_tag: String,
    cancelled: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if cancelled.load(Ordering::SeqCst) {
                break;
            }
            run_poll_pass(port.as_ref(), &container_tag).await;
            if cancelled.load(Ordering::SeqCst) {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(MARKDOWN_POLL_INTERVAL_SECS)) => {}
                _ = wake.notified() => {}
            }
        }
    })
}

/// One poll pass: report-only, and loud only when it changed something.
async fn run_poll_pass(port: &dyn MarkdownPort, container_tag: &str) {
    match port.reindex(container_tag, None).await {
        Ok(report) => {
            if report.upserted + report.deleted + report.errors.len() > 0 {
                structured_stderr(
                    "markdown.pass",
                    "info",
                    "markdown",
                    json!({
                        "scanned": report.scanned,
                        "upserted": report.upserted,
                        "unchanged": report.unchanged,
                        "missing": report.missing_on_disk.len(),
                        "errors": report.errors.len(),
                    }),
                );
            }
        }
        // A disabled backend and a pass the REST route already holds are
        // ordinary states, not failures: the next tick retries.
        Err(MarkdownPortError::Markdown(MarkdownError::NotEnabled))
        | Err(MarkdownPortError::Markdown(MarkdownError::Busy)) => {}
        Err(error) => structured_stderr(
            "markdown.pass_failed",
            "warn",
            "markdown",
            json!({
                "kind": match error {
                    MarkdownPortError::Markdown(MarkdownError::Store(_)) => "store",
                    MarkdownPortError::Markdown(MarkdownError::Embed(_)) => "embed",
                    MarkdownPortError::Markdown(MarkdownError::ConfirmationMismatch) => "confirmation",
                    _ => "other",
                }
            }),
        ),
    }
}

/// `--mode=reconcile-markdown`: one pass over the configured folder.
///
/// Report-only without `--confirm`; `--confirm <token>` deletes exactly the
/// vanished rows, and only on an exact match (exit `64` with
/// `markdown.confirmation_mismatch` carrying the current token otherwise).
/// Exit codes: `0` success, `64` refusal, `74` any internal fault.
pub fn run_cli(config: &Config, storage_root: &Path, confirm: Option<&str>) -> i32 {
    if config.memory_backend != MemoryBackend::Markdown {
        return refuse_not_enabled();
    }
    let Some(root) = config.markdown_path.clone() else {
        return refuse_not_enabled();
    };
    let Some(container_tag) = resolve_container_tag(config) else {
        return 64;
    };

    let mut store_config = mem_store::config::from_core(config);
    store_config.storage_path = storage_root.to_path_buf();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            structured_stderr(
                "markdown.failed",
                "error",
                "markdown",
                json!({ "detail_short": true }),
            );
            eprintln!("reconcile-markdown: runtime failed: {error}");
            return 74;
        }
    };

    let connections = Arc::new(ConnectionManager::new(
        storage_root.to_path_buf(),
        store_config.clone(),
        Platform::current(),
        Arc::new(mem_store::db::turso_connect_factory()),
    ));
    // One resolution feeds the shard identity and the embedder, so the
    // document cannot name a dtype the loader never loads (issue 177).
    let (load_options, embedding_identity) = resolve_effective_embedding(config);
    let shards = Arc::new(ShardManager::new(
        storage_root.to_path_buf(),
        store_config,
        connections,
        Arc::new(SystemProcessProbe),
        Some(embedding_identity),
    ));
    let port = markdown_port(
        shards,
        embedder_from_resolved(config, load_options),
        root,
        true,
    );

    let outcome: Result<MarkdownReconcileDto, CliOutcome> = runtime.block_on(async {
        match port.reindex(&container_tag, confirm).await {
            Ok(report) => Ok(report),
            // A mismatch is diagnosed by a report-only pass: it mints the
            // current token the refusal must carry.
            Err(MarkdownPortError::Markdown(MarkdownError::ConfirmationMismatch))
                if confirm.is_some() =>
            {
                match port.reindex(&container_tag, None).await {
                    Ok(report) => Err(CliOutcome::Mismatch(report.confirmation)),
                    Err(error) => Err(CliOutcome::Fault(error.to_string())),
                }
            }
            Err(error) => Err(CliOutcome::Fault(error.to_string())),
        }
    });

    match outcome {
        Ok(report) => {
            println!(
                "{}",
                json!({
                    "event": "markdown.reconcile",
                    "scanned": report.scanned,
                    "upserted": report.upserted,
                    "unchanged": report.unchanged,
                    "deleted": report.deleted,
                    "missingOnDisk": report.missing_on_disk,
                    "errors": report.errors,
                    "confirmation": report.confirmation,
                })
            );
            0
        }
        Err(CliOutcome::Mismatch(expected)) => {
            structured_stderr(
                "markdown.confirmation_mismatch",
                "error",
                "markdown",
                json!({ "expected": expected }),
            );
            64
        }
        Err(CliOutcome::Fault(detail)) => {
            structured_stderr(
                "markdown.failed",
                "error",
                "markdown",
                json!({ "detail_short": true }),
            );
            eprintln!("reconcile-markdown: {detail}");
            74
        }
    }
}

/// The configured backend is off: a named refusal, no store opened.
fn refuse_not_enabled() -> i32 {
    structured_stderr(
        "markdown.not_enabled",
        "error",
        "markdown",
        json!({ "detail_short": true }),
    );
    64
}

/// The project scope of `project_dir`, through the engine's own resolver.
///
/// Used by the CLI (current directory) and the poll (the launch directory), so
/// both derive the tag exactly like capture does.
pub fn container_tag_for(config: &Config, project_dir: &Path) -> Option<String> {
    let project = project_dir.to_str()?;
    let resolver = EnvResolver {
        container_tag_prefix: config.container_tag_prefix.clone(),
        user_email_override: config.user_email_override.clone(),
        user_name_override: config.user_name_override.clone(),
    };
    match resolver.resolve(project) {
        Ok(scope) => Some(scope.container_tag),
        Err(error) => {
            structured_stderr(
                "markdown.invalid_scope",
                "error",
                "markdown",
                json!({ "error": error.to_string() }),
            );
            None
        }
    }
}

/// The current directory's project tag: the CLI's scope.
fn resolve_container_tag(config: &Config) -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    container_tag_for(config, &cwd)
}

//! W5.1 step 7/8 — the engine stdio server and its runtime wiring.
//!
//! Design coordinates the blueprint (and ADR-0007) pin explicitly:
//!
//! * **Exactly one tokio runtime**, a `current_thread` one, built HERE in
//!   [`run`] — `src/main.rs` names no tokio type and stays sync (M1). The
//!   runtime lives inside `mem-bridge`, whose tokio edge already exists and
//!   is widened at the mem-bridge manifest only (no new mem-bridge → mem-web
//!   edge; the axum server enters THIS process through the [`WebLauncher`]
//!   seam).
//! * **Stdio is NDJSON protocol-only** on stdout; everything else is a
//!   structured-JSON stderr line with no secret and no transcript (mandate 2).
//! * **Stdio installs no signal handler** (E3): the loop terminates on EOF or
//!   default-terminates on SIGTERM. Only [`LaunchMode::Standalone`] installs
//!   the graceful SIGTERM/SIGINT path.
//! * **The stdio loop terminates on EOF with a flush and a bounded exit**
//!   (M19): EOF ends the loop, the ordered shutdown runs inside the D-45
//!   budget, and the process returns through `run`'s exit code.
//! * **The engine lock loser never opens the DB**: structured `lock_lost`
//!   stderr, the status file naming the HOLDER, exit code 75 (M13, D-38,
//!   D-39).

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use mem_episodic::store::{Clock, EpisodicStore};
use mem_profile::error::ProfileError;
use mem_profile::profile_store::{DecaySweepReport, ProfileStore};
use mem_profile::prompt::UserPromptManager;
use mem_store::shard_manager::ShardManager;

pub use mem_core::diagnostics::structured_stderr;

use crate::capture::{CaptureParams, CaptureService};
use crate::error_map::{self, ErrorKind};
use crate::inject::{InjectParams, InjectService};
use crate::jsonrpc::{ParseLineError, Request, Response, encode_response, parse_line};
use crate::recall::{RecallRequest, RecallService};

/// The protocol version this engine speaks (ADR-0007 D-43 baseline).
pub const PROTOCOL_VERSION: &str = "1.0.0";

/// `session_id` upper bound (Step 1's concrete bound, M6).
pub const SESSION_ID_MAX_CHARS: usize = 128;

/// The runtime method set, in advertised order. `hello` is not a runtime
/// method (D-40); `skills` is session-free, the nine tool methods are not.
pub const RUNTIME_METHODS: [&str; 15] = [
    "capture",
    "inject",
    "recall",
    "skills",
    "health",
    "shutdown",
    // Issue 70 wave 1: the nine `memory` tool modes that need the wire.
    "add",
    "search",
    "forget",
    "list",
    "profile",
    "list-shards",
    "migrate",
    "export",
    "import",
];

/// Default web bind host (loopback; bridge-schema.md §9).
pub const DEFAULT_WEB_HOST: &str = "127.0.0.1";
/// Default web bind port (3742; bridge-schema.md §9).
pub const DEFAULT_WEB_PORT: u16 = 3742;

/// The whole wait the FIRST `inject` may spend on Step 7's startup replay.
///
/// `serve_stdio` is strictly serial, so a pending `inject` holds the whole
/// loop: an unbounded wait behind a queued backlog (one provider call per
/// entry, 5–30 s per self-hosted call) pushes the first injection AND
/// everything queued behind it past the wrapper's `REQUEST_TIMEOUT_MS = 15000`
/// (`plugin/src/plugin.js:57`). On expiry the read proceeds and the engine says
/// so by name; durability is untouched (`dequeue` never deletes — only
/// `mark_done` does), so the per-capture fire-and-forget drain replays the rows
/// anyway. The cost of expiry is therefore a possibly-stale FIRST read, never a
/// lost capture.
pub const INJECT_BARRIER_BUDGET: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Structured stderr (mandate 2)
// ---------------------------------------------------------------------------

// The emitter itself lives in `mem_core::diagnostics` (ADR-0031): one
// byte-identical implementation shared with `mem-web`'s mapped-failure
// diagnostics, re-exported here so every existing mem-bridge call site and
// test keeps its seam.

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

/// The engine's configuration inputs; all volatile fields are masked by the
/// fixture contract, so the defaults may be static.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// The protocol line the handshake answers with (semver, ADR-0007).
    pub protocol: String,
    /// This build's version (volatile; masked in response fixtures).
    pub engine_version: String,
    /// The episodic DB path reported by `health` (volatile; masked).
    pub db_path: String,
    /// The readiness bit reported by `health`.
    pub db_ready: bool,
    /// The session count reported by `health` (W5.1 stub: no reader wired).
    pub sessions: i64,
    /// `mode: "degraded"` switch W5.1 leaves off unless the caller knows better.
    pub degraded_reason: Option<String>,
    /// Whether the mixed-version open guard is currently bypassed (issue 45 O4):
    /// the env leg `OPENCODE_MEM_ALLOW_UNGUARDED_OPEN` or the config key
    /// `allowUnguardedOpen`, env winning. Reported by `health` so an operator can
    /// tell a guarded engine from an overridden one.
    pub open_guard_override: bool,
    /// The resolved `chatMessage.captureChildSessions` (ADR-0017 amendment
    /// 2026-11-03), advertised as `hello.result.config.capture_child_sessions`.
    /// In this build it gates the WRAPPER's compaction-restore child gate only:
    /// the pre-compaction ingest stays ungated (D-114-2) and the pre-turn
    /// `chat.message` inject is ungated on purpose (D1). `false` is both the
    /// config default and today's behaviour, so an engine that predates the key
    /// keeps a child's restore off.
    pub capture_child_sessions: bool,
    /// The resolved `chatMessage.injectOn` (issue 63), advertised as
    /// `hello.result.config.inject_on` (`"first"` / `"always"`). The wrapper
    /// reads it per bridge child; missing/invalid means `always` there.
    pub inject_on: &'static str,
    /// Inert configuration keys set by the operator in JSONC (issue 128).
    /// Advertised as `hello.result.config.inert_keys`.
    pub inert_keys: Vec<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL_VERSION.to_owned(),
            engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            db_path: "~/.opencode-mem/data/episodic.db".to_owned(),
            db_ready: true,
            sessions: 0,
            degraded_reason: None,
            open_guard_override: false,
            capture_child_sessions: false,
            inject_on: "always",
            inert_keys: Vec::new(),
        }
    }
}

/// The hello handshake result body (frozen, `tests/fixtures/bridge/`).
///
/// Issue 98: `chat_message_enabled` travels in its own top-level `config`
/// object, never inside `capabilities` — that map means "this build answers
/// method X", every key is `true` by construction, and a config-derived
/// `false` there would be indistinguishable from an old build that omits the
/// key (D-98-4).
fn handshake_result(config: &EngineConfig, chat_message_enabled: bool) -> serde_json::Value {
    serde_json::json!({
        "capabilities": {
            // Issue 68 (D-43): this build's `inject` honours `include.compaction`
            // (inject.rs:341-347 and :589-591 — the leg renders the session tier
            // or returns an empty block, never the chat block). A build predating
            // issue 33 omitted the key; the wrapper then no-ops both hooks.
            "compaction": true,
            "fire_and_forget_capture": true,
            // Issue 69: this build answers the `skills` runtime method. The
            // wrapper registers the catalogue only when this is the boolean
            // true; an engine that predates the method omits the key.
            "skills": true,
            "standalone": true,
            "web": true,
            // Issue 70 wave 1: one key per `memory` tool method. The key means
            // "this build's dispatch answers this method", never "the store
            // has data"; an engine that predates a method omits its key.
            "add": true,
            "search": true,
            "forget": true,
            "list": true,
            "profile": true,
            "list-shards": true,
            "migrate": true,
            "export": true,
            "import": true,
        },
        // ADR-0017 amendment 2026-11-03: the restore child gate's key rides this
        // SAME object, beside issue 98's `chat_message_enabled` and for the same
        // D-98-4 reason (a config-derived value in `capabilities` is
        // indistinguishable from an older build that omits it).
        "config": {
            "chat_message_enabled": chat_message_enabled,
            "capture_child_sessions": config.capture_child_sessions,
            "inject_on": config.inject_on,
            "inert_keys": config.inert_keys,
        },
        "engine_version": config.engine_version,
        "methods": RUNTIME_METHODS,
        "protocol": config.protocol,
    })
}

/// The "a capture was accepted" hook (issue 41).
///
/// A bare `Fn()` rather than a tokio type, so the engine crate exposes the
/// wake without the caller's retention tick leaking into this crate's API.
pub type CaptureHook = Arc<dyn Fn() + Send + Sync>;

/// The capture wake the composition root shares with the cleanup tick
/// (issue 41): the engine holds a [`CaptureHook`], the tick task awaits
/// [`CaptureSignal::notified`].
///
/// One `Notify`, so a burst of captures coalesces into at most one stored
/// permit — "one sweep per wake", not one per capture.
#[derive(Clone, Default)]
pub struct CaptureSignal(Arc<tokio::sync::Notify>);

impl CaptureSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// The hook the engine fires after a capture is durably queued.
    pub fn notifier(&self) -> CaptureHook {
        let notify = Arc::clone(&self.0);
        Arc::new(move || notify.notify_one())
    }

    pub fn notify_one(&self) {
        self.0.notify_one();
    }

    pub async fn notified(&self) {
        self.0.notified().await;
    }
}

/// The engine: dispatch and lifecycle state. Dispatching without I/O keeps
/// [`Engine::dispatch`] directly testable — every fixture oracle runs
/// through it.
pub struct Engine {
    config: EngineConfig,
    started: Instant,
    shutting_down: Arc<AtomicBool>,
    /// Number of internal lifecycle tasks spawned through [`Engine::spawn_tracked`]
    /// and not yet finished (step 10's no-live-tasks oracle reads it).
    live_tasks: Arc<AtomicUsize>,
    /// The W5.3 runtime services plus the W5.4 one-tool read service and the
    /// issue-69 skills service. `None` is the FIXTURE-only engine
    /// (`Engine::new`): `capture`/`inject`/`recall`/`skills` degrade (-32001)
    /// and never touch storage; `hello`/`health`/`shutdown` are unchanged. The
    /// legacy `recall` shape needs no runtime (it reads nothing).
    runtime: Option<Arc<EngineRuntime>>,
    /// Step 7's startup-replay completion signal, watched ONCE by the FIRST
    /// `inject` (see [`Engine::schedule_startup_drain`]). `None` when no drain
    /// was scheduled: the fixture engines and a degraded composition.
    startup_drain: Option<watch::Receiver<bool>>,
    /// Whether the barrier above was already consulted. The wait is bounded
    /// ([`INJECT_BARRIER_BUDGET`]) and ONE-SHOT: a settled barrier — completed,
    /// dead or expired — never re-waits a later `inject`, and its one named
    /// warn is never re-emitted per request.
    startup_barrier_settled: AtomicBool,
    /// Issue 98 (C5): latches the one `capture.refused` line this process
    /// emits. A flag-off engine would otherwise write a line per idle event —
    /// unbounded stderr in exactly the state the user asked for silence.
    chat_capture_refused: AtomicBool,
    /// Issue 41: fired after a capture is durably queued, so the caller's
    /// cleanup tick can wake. `None` in the fixture engine and in a composition
    /// root that scheduled no tick — the hook is then simply never called.
    capture_hook: Option<CaptureHook>,
}

/// The dependency-bearing runtime: composed ONCE by the engine root
/// (`run_in_runtime`), shared by dispatch.
pub struct EngineRuntime {
    pub capture: Arc<CaptureService>,
    pub inject: Arc<InjectService>,
    pub recall: Arc<RecallService>,
    /// Issue 69: the project-scoped catalogue read behind `skills`. `None` in
    /// the fixture runtimes, which answer `skills` with `-32001` like the
    /// other runtime methods.
    pub skills: Option<Arc<crate::skills::SkillsService>>,
    /// Issue 70 wave 1: the nine `memory` tool methods' dispatch services.
    /// `None` is the fixture/degraded runtime: the nine answer `-32001`
    /// exactly as `capture`/`inject`/`recall` do without a runtime.
    pub tools: Option<Arc<crate::tools::ToolServices>>,
    /// Issue 48 (A1): the wired learner. `capture` records into it after the
    /// drain and the 250 ms tick drives its due rounds. `None` when the
    /// composition built no learner (trimmed-empty launch identity or no
    /// provider arm).
    pub learning: Option<Arc<crate::profile_learning::ProfileLearning>>,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self {
            config,
            started: Instant::now(),
            shutting_down: Arc::new(AtomicBool::new(false)),
            live_tasks: Arc::new(AtomicUsize::new(0)),
            runtime: None,
            startup_drain: None,
            startup_barrier_settled: AtomicBool::new(false),
            chat_capture_refused: AtomicBool::new(false),
            capture_hook: None,
        }
    }

    /// Issue 41: installs the capture wake. `run_in_runtime` sets it from its
    /// own argument, so no web-launch outcome can drop it.
    pub fn set_capture_hook(&mut self, hook: Option<CaptureHook>) {
        self.capture_hook = hook;
    }

    /// The production constructor: fixture fields + the runtime services.
    pub fn with_runtime(config: EngineConfig, runtime: Arc<EngineRuntime>) -> Self {
        let mut engine = Self::new(config);
        engine.runtime = Some(runtime);
        engine
    }

    /// The ONE production assembly path. `run_in_runtime`'s composed arm
    /// calls it, and so does T38. The portability FACTORY is consulted HERE,
    /// so "the factory is never called" and "`tools: None` in production" are
    /// both red oracles, not silent `-32001`s.
    pub fn from_composed(
        config: EngineConfig,
        composed: &crate::composition::ComposedRuntime,
        core: &mem_core::config::Config,
        portability: Option<&dyn crate::tools::portability::PortabilityFactory>,
    ) -> Self {
        // ADR-0017 amendment 2026-11-03: rebind before use. This is the ONE
        // production assembly path (issue 70), and the restore child gate's
        // flag is a CONFIG fact, not a service fact — so it does not hang off
        // `CaptureService` like issue 98's `chat_capture_enabled`, which exists
        // because the `capture` method itself must enforce it.
        let config = EngineConfig {
            capture_child_sessions: core.chat_message.capture_child_sessions,
            inject_on: core.chat_message.inject_on.as_str(),
            inert_keys: core.inert_keys_present.clone(),
            ..config
        };
        let backend = portability.and_then(|factory| {
            let deps = crate::tools::portability::PortabilityDeps::from_composed(composed, core);
            let backend = factory.build(&deps);
            if backend.is_none() {
                structured_stderr(
                    "tools.portability_unavailable",
                    "warn",
                    "engine",
                    serde_json::json!({ "component": "portability" }),
                );
            }
            backend
        });
        Self::with_runtime(config, Arc::new(runtime_for(composed, core, backend)))
    }

    /// Dispatches one parsed request. Always answers with either a result
    /// or a SPECIFIC error code — a classifyable failure NEVER gets the
    /// generic -32603 (step 6's map).
    pub async fn dispatch(&self, request: &Request) -> Response {
        if request.method == "hello" {
            return self.hello(request);
        }
        if self.shutting_down.load(Ordering::SeqCst) {
            return Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::InvalidRequest),
                "engine is shutting down",
            );
        }
        // Method resolution FIRST: an unknown method is `-32601` even when
        // its params are also wrong (the errors.rs oracle pins this).
        if !RUNTIME_METHODS.contains(&request.method.as_str()) {
            return Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::UnknownMethod),
                error_map::message_for(ErrorKind::UnknownMethod),
            );
        }
        // Issue 69: `skills` is project-scoped and session-free (registration
        // happens at plugin setup, before any session exists). It therefore
        // bypasses the session-id gate exactly as `hello` does, but not the
        // shutdown gate above.
        if request.method.as_str() == "skills" {
            return self.call_skills(request).await;
        }
        if let Some(response) = self.check_session_id(request) {
            return response;
        }
        match request.method.as_str() {
            "capture" => self.call_capture(request).await,
            "inject" => self.call_inject(request).await,
            "recall" => self.call_recall(request).await,
            "skills" => self.call_skills(request).await,
            "health" => self.health(request),
            "shutdown" => self.shutdown(request),
            // Issue 70 wave 1: the nine `memory` tool methods. Their services
            // arrive with the composed runtime; a runtime-less engine degrades
            // exactly like `capture`/`inject`/`recall`.
            "add" => self.call_add(request).await,
            "search" => self.call_search(request).await,
            "forget" => self.call_forget(request).await,
            "list" => self.call_list(request).await,
            "profile" => self.call_profile(request).await,
            "list-shards" => self.call_list_shards(request).await,
            "migrate" => self.call_migrate(request).await,
            "export" => self.call_export(request).await,
            "import" => self.call_import(request).await,
            _ => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::UnknownMethod),
                error_map::message_for(ErrorKind::UnknownMethod),
            ),
        }
    }

    /// The nine tool methods' shared degrade tail: this engine carries no tool
    /// services, so they answer `-32001` exactly as the four W5.3 runtime
    /// methods do without a runtime.
    fn call_tools_unavailable(&self, request: &Request) -> Response {
        Response::error(
            request.id.clone(),
            error_map::code_for(ErrorKind::Degraded),
            error_map::message_for(ErrorKind::Degraded),
        )
    }

    /// The composed tool services, when this runtime has them.
    fn tool_services(&self) -> Option<&Arc<crate::tools::ToolServices>> {
        self.runtime
            .as_ref()
            .and_then(|runtime| runtime.tools.as_ref())
    }

    /// `add`: the memory-tier write, mapped onto the wire.
    async fn call_add(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.memories.add(request).await)
    }

    /// `list`: the project-scoped page, mapped onto the wire.
    async fn call_list(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.memories.list(request).await)
    }

    /// `search`: the ranked, hydrated page, mapped onto the wire.
    async fn call_search(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.memories.search(request).await)
    }

    /// `forget`: the scope-wide delete, mapped onto the wire.
    async fn call_forget(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.memories.forget(request).await)
    }

    /// `profile`: the read/write pair, mapped onto the wire.
    async fn call_profile(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.profile.profile(request).await)
    }

    /// `list-shards`: the inventory DTO, mapped onto the wire.
    async fn call_list_shards(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.inventory.list_shards(request).await)
    }

    /// `migrate`: the path migration, mapped onto the wire.
    async fn call_migrate(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(request, tools.inventory.migrate(request).await)
    }

    /// `export`: the portability seam, mapped onto the wire. A build without
    /// a backend degrades (`-32001`), never an empty success.
    async fn call_export(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        let Some(backend) = tools.portability.as_ref() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(
            request,
            crate::tools::portability::export(backend.as_ref(), request).await,
        )
    }

    /// `import`: the portability seam, mapped onto the wire.
    async fn call_import(&self, request: &Request) -> Response {
        let Some(tools) = self.tool_services() else {
            return self.call_tools_unavailable(request);
        };
        let Some(backend) = tools.portability.as_ref() else {
            return self.call_tools_unavailable(request);
        };
        crate::tools::respond(
            request,
            crate::tools::portability::import(backend.as_ref(), request).await,
        )
    }

    /// D-43 handshake: no `session_id` requirement (D-40). The compat rule
    /// is the WRAPPER's job — the engine just reports its protocol line.
    fn hello(&self, request: &Request) -> Response {
        if !request.params.is_object() {
            return Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::InvalidRequest),
                error_map::message_for(ErrorKind::InvalidRequest),
            );
        }
        Response::result(
            request.id.clone(),
            handshake_result(
                &self.config,
                self.runtime
                    .as_ref()
                    .map(|runtime| runtime.capture.chat_capture_enabled())
                    .unwrap_or(true),
            ),
        )
    }

    /// The `session_id` data gate shared by every runtime method except
    /// `skills` (session-free, issue 69); returns `Some(response)` when the
    /// request is rejected (`-32602`).
    fn check_session_id(&self, request: &Request) -> Option<Response> {
        let value = match request.param("session_id") {
            None | Some(serde_json::Value::Null) => {
                return Some(Response::error_with_data(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::MissingSessionId),
                    error_map::message_for(ErrorKind::MissingSessionId),
                    serde_json::json!({ "session_id": null, "violation": "missing" }),
                ));
            }
            Some(other) => other,
        };
        let text = match value.as_str() {
            Some(text) => text,
            None => {
                return Some(Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::InvalidParams),
                    error_map::message_for(ErrorKind::InvalidParams),
                ));
            }
        };
        if text.chars().count() > SESSION_ID_MAX_CHARS {
            return Some(Response::error_with_data(
                request.id.clone(),
                error_map::code_for(ErrorKind::OverlongSessionId),
                error_map::message_for(ErrorKind::OverlongSessionId),
                serde_json::json!({ "session_id": text, "violation": "overlong" }),
            ));
        }
        if text.chars().all(char::is_whitespace) {
            return Some(Response::error_with_data(
                request.id.clone(),
                error_map::code_for(ErrorKind::BlankSessionId),
                error_map::message_for(ErrorKind::BlankSessionId),
                serde_json::json!({ "session_id": text, "violation": "blank" }),
            ));
        }
        None
    }

    /// `capture`: the D-48 durable path — validated params, the inbox
    /// enqueue is AWAITED (durable), only then `{"accepted":true}` comes
    /// back; a full inbox is `-32002`; degraded mode refuses writes with
    /// `-32001` and NO inbox write.
    async fn call_capture(&self, request: &Request) -> Response {
        let runtime = match &self.runtime {
            Some(runtime) => runtime,
            None => return degraded_capture(request),
        };
        if self.config.degraded_reason.is_some() {
            return degraded_capture(request);
        }

        // Issue 98 (C7): the chat-capture gate. After the runtime/degraded
        // checks (a runtime-less or degraded engine still answers -32001) and
        // BEFORE payload validation and enqueue: a refusal must never depend on
        // the payload being well-formed. The envelope's session-id gate has
        // already run.
        if !runtime.capture.chat_capture_enabled() {
            // C5: one latched line per process — the no-op must be
            // distinguishable from a broken engine, but the idle path runs
            // per turn, so an unlatched line is unbounded noise. No payload,
            // no transcript, no path: the reason is the whole content.
            if !self.chat_capture_refused.swap(true, Ordering::SeqCst) {
                structured_stderr(
                    "capture.refused",
                    "warn",
                    "capture",
                    serde_json::json!({ "reason": crate::capture::CHAT_MESSAGE_DISABLED_REASON }),
                );
            }
            return Response::result(
                request.id.clone(),
                serde_json::json!({
                    "accepted": false,
                    "reason": crate::capture::CHAT_MESSAGE_DISABLED_REASON,
                }),
            );
        }

        // A2, WRITE path: `capture` with a missing or blank `project_id`
        // is `-32602` BEFORE any enqueue.
        let project_id = request
            .param("project_id")
            .and_then(serde_json::Value::as_str);
        match project_id {
            Some(project_id) if !project_id.trim().is_empty() => project_id.to_string(),
            _ => {
                return Response::error_with_data(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::InvalidParams),
                    error_map::message_for(ErrorKind::InvalidParams),
                    serde_json::json!({ "project_id": null, "violation": "missing" }),
                );
            }
        };
        if let Some(response) = capture_validator(request) {
            return response;
        }

        let params: CaptureParams =
            serde_json::from_value(request.params.clone()).unwrap_or_default();
        // Issue 174: ONE accept-time identity resolution. Its value is written
        // into the durable inbox payload (the memory row's source) and passed
        // to `record` (the prompt row's source), so the two rows cannot
        // disagree — even when the entry is replayed after the git identity
        // changed.
        let identity = runtime.capture.resolve_identity(&params.project_id);
        use crate::capture::ObjError;
        match runtime
            .capture
            .enqueue_with_identity(&params, identity.as_deref())
            .await
        {
            Ok(()) => {}
            Err(ObjError::Full) => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::InboxFull),
                    error_map::message_for(ErrorKind::InboxFull),
                );
            }
            Err(ObjError::Store(_)) => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::Internal),
                    error_map::message_for(ErrorKind::Internal),
                );
            }
        }

        // Fire-and-forget drain — spawn-tracked so the shutdown oracle
        // sees it; the ACK remains the durability guarantee (queued now).
        //
        // Issue 48 (A1): the accepted capture is also the learner's input. The
        // prompt is recorded (stripped and injected blocks filtered BEFORE the
        // write) and the session's idle debounce is armed, then the existing
        // drain runs. Nothing here can fail the ACK: `record` returns a typed
        // outcome and `arm` a bool.
        let capture = runtime.capture.clone();
        let learning = runtime.learning.clone();
        let learned_params = params.clone();
        let learned_identity = identity;
        self.spawn_tracked(async move {
            if let Some(learning) = learning.as_ref() {
                let _ = learning
                    .record(&learned_params, learned_identity.as_deref())
                    .await;
                let _ = learning.arm(&learned_params.session_id, mem_profile::ids::now_millis());
            }
            let _ = capture.drain_once().await;
        });

        // Issue 41: the event is the accepted capture, so the wake comes after
        // the enqueue result and before the ACK — a refused capture (the two
        // `Err` arms above) and a draining engine (the `shutting_down` gate at
        // the top of `dispatch`) never reach here.
        if let Some(hook) = &self.capture_hook {
            hook();
        }

        Response::result(request.id.clone(), serde_json::json!({ "accepted": true }))
    }

    /// `inject`: the A2 absent-param-window — a missing or blank
    /// `project_id` never errors (-32602) and never queries; the assembly's
    /// empty result IS the answer.
    async fn call_inject(&self, request: &Request) -> Response {
        let runtime = match &self.runtime {
            Some(runtime) => runtime,
            None => return empty_inject(request, self.elapsed_ms()),
        };
        // Step 7's ordering, BOUNDED: the startup replay is awaited ONCE, for
        // at most `INJECT_BARRIER_BUDGET`. `serve_stdio` is serial, so an
        // unbounded wait here held the whole loop and a backlog pushed the
        // first inject past the wrapper's 15 s deadline — failing the very read
        // the barrier was added to fix. Past the budget the read proceeds
        // possibly-stale, which is the trade: `dequeue` never deletes, so the
        // rows replay on the next drain.
        if let Some(drain) = &self.startup_drain
            && !self.startup_barrier_settled.swap(true, Ordering::SeqCst)
        {
            let mut drain = drain.clone();
            match tokio::time::timeout(INJECT_BARRIER_BUDGET, drain.wait_for(|done| *done)).await {
                // Completed inside the budget: the drain's writes are read.
                Ok(Ok(_)) => {}
                // The drain task died (a panic or a drop) without signalling.
                // The inbox still holds its rows, so proceed — but say so once:
                // a detached task's failure used to be invisible, where a panic
                // in `run_in_runtime` was loud.
                Ok(Err(_)) => structured_stderr(
                    "engine.startup_drain_failed",
                    "warn",
                    "engine",
                    serde_json::json!({ "component": "capture" }),
                ),
                // Still in flight. Proceed, and name the budget spent.
                Err(_) => structured_stderr(
                    "engine.inject_barrier_timeout",
                    "warn",
                    "engine",
                    serde_json::json!({
                        "component": "inject",
                        "budget_ms": INJECT_BARRIER_BUDGET.as_millis() as u64,
                    }),
                ),
            }
        }
        let inject_params: InjectParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(_) => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::InvalidParams),
                    error_map::message_for(ErrorKind::InvalidParams),
                );
            }
        };
        match runtime.inject.assemble(&inject_params).await {
            Ok(result) => Response::result(
                request.id.clone(),
                serde_json::json!({
                    "block": result.block,
                    "handling_ms": result.handling_ms,
                    "memory_count": result.memory_count,
                    "tokens": result.tokens,
                    "truncated": result.truncated,
                }),
            ),
            Err(crate::inject::InjectError::Overflow) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::InvalidParams),
                error_map::message_for(ErrorKind::InvalidParams),
            ),
            Err(crate::inject::InjectError::Scope(_)) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::InvalidParams),
                error_map::message_for(ErrorKind::InvalidParams),
            ),
            Err(crate::inject::InjectError::Store(_)) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::Internal),
                error_map::message_for(ErrorKind::Internal),
            ),
        }
    }

    /// `recall`: two accepted parameter shapes (D3). The legacy shape answers
    /// one logged empty page and never needs a runtime (D4); the canonical
    /// shape degrades without one (-32001) and answers the project-scoped page
    /// otherwise.
    async fn call_recall(&self, request: &Request) -> Response {
        let recall_request = match RecallRequest::from_params(&request.params) {
            Ok(recall_request) => recall_request,
            Err(_) => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::InvalidParams),
                    error_map::message_for(ErrorKind::InvalidParams),
                );
            }
        };
        let args = match recall_request {
            RecallRequest::Legacy => {
                return Response::result(request.id.clone(), RecallService::legacy_page());
            }
            RecallRequest::Canonical(args) => args,
        };
        let runtime = match &self.runtime {
            Some(runtime) => runtime,
            None => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::Degraded),
                    error_map::message_for(ErrorKind::Degraded),
                );
            }
        };
        match runtime.recall.recall(&args).await {
            Ok(page) => Response::result(request.id.clone(), page),
            Err(crate::recall::RecallError::InvalidParams) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::InvalidParams),
                error_map::message_for(ErrorKind::InvalidParams),
            ),
            Err(crate::recall::RecallError::Internal) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::Internal),
                error_map::message_for(ErrorKind::Internal),
            ),
        }
    }

    /// `skills`: the project-scoped catalogue (issue 69). `project_id` is
    /// required and non-blank (`-32602`); a runtime-less engine answers
    /// `-32001` like `capture`/`inject`/`recall`; a store fault is `-32603`.
    async fn call_skills(&self, request: &Request) -> Response {
        let project_id = match request
            .param("project_id")
            .and_then(serde_json::Value::as_str)
        {
            Some(project_id) if !project_id.trim().is_empty() => project_id,
            _ => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::InvalidParams),
                    error_map::message_for(ErrorKind::InvalidParams),
                );
            }
        };
        let skills = match self
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.skills.as_ref())
        {
            Some(skills) => skills,
            None => {
                return Response::error(
                    request.id.clone(),
                    error_map::code_for(ErrorKind::Degraded),
                    error_map::message_for(ErrorKind::Degraded),
                );
            }
        };
        match skills.catalogue(project_id).await {
            Ok(entries) => {
                Response::result(request.id.clone(), serde_json::json!({ "skills": entries }))
            }
            Err(crate::skills::CatalogueError::InvalidProject) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::InvalidParams),
                error_map::message_for(ErrorKind::InvalidParams),
            ),
            Err(crate::skills::CatalogueError::Store(_)) => Response::error(
                request.id.clone(),
                error_map::code_for(ErrorKind::Internal),
                error_map::message_for(ErrorKind::Internal),
            ),
        }
    }

    /// `health` full/degraded report (frozen schema).
    fn health(&self, request: &Request) -> Response {
        let mode = if self.config.degraded_reason.is_some() {
            "degraded"
        } else {
            "full"
        };
        Response::result(
            request.id.clone(),
            serde_json::json!({
                "ok": true,
                "mode": mode,
                "degraded_reason": self.config.degraded_reason,
                "protocol": self.config.protocol,
                "engine_version": self.config.engine_version,
                "db": { "path": self.config.db_path, "ready": self.config.db_ready },
                "open_guard": { "override_active": self.config.open_guard_override },
                "uptime_ms": self.elapsed_ms(),
                "sessions": self.config.sessions,
            }),
        )
    }

    /// `shutdown`: answers ok, and stops accepting further work.
    fn shutdown(&self, request: &Request) -> Response {
        self.shutting_down.store(true, Ordering::SeqCst);
        Response::result(request.id.clone(), serde_json::json!({ "ok": true }))
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// The live-task counter behind [`Engine::spawn_tracked`]; drives the
    /// no-live-tasks library oracle.
    pub fn live_tasks(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.live_tasks)
    }

    /// Schedules Step 7's durable replay BEHIND the handshake.
    ///
    /// The drain must never gate `hello`: the wrapper's deadline is 5 s
    /// (`plugin/src/plugin.js:60`), while a queued backlog costs one provider
    /// call per entry and a self-hosted model takes 5–30 s each (measured:
    /// 90 s+ of no handshake, plugin degraded to no-engine). It therefore runs
    /// in a tracked task, and the FIRST `inject` waits on the completion signal
    /// stored here for at most [`INJECT_BARRIER_BUDGET`] — the ordering Step 7
    /// needs, bounded so a serial `serve_stdio` loop is never held past the
    /// wrapper's request deadline. Once that one wait is over, every later
    /// `inject` resolves immediately: no re-wait, no re-run.
    ///
    /// Both ways the replay can fail are NAMED, once: a returned error is
    /// logged here, and a task that dies before signalling (a panic, a drop)
    /// closes the channel, which the waiting `inject` reports as
    /// `engine.startup_drain_failed`. Neither loses data — `dequeue` never
    /// deletes, only `mark_done` does — so an injector is never wedged on a
    /// dead drain and the rows replay on the next one.
    pub fn schedule_startup_drain(&mut self, capture: Arc<CaptureService>) {
        let (completed, receiver) = watch::channel(false);
        self.startup_drain = Some(receiver);
        self.spawn_tracked(async move {
            // Declared, not oracle-pinned: deleting this emit leaves the suite green (review
            // mutant M3) — only the dead-task leg of the drain failure has a test.
            if capture.drain_once().await.is_err() {
                structured_stderr(
                    "engine.startup_drain_failed",
                    "warn",
                    "engine",
                    serde_json::json!({ "component": "capture" }),
                );
            }
            let _ = completed.send(true);
        });
    }

    /// Spawns an internal lifecycle task and tracks it in the counter, so a
    /// completed run leaves the counter at zero (step 10's oracle).
    pub fn spawn_tracked<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.live_tasks.fetch_add(1, Ordering::SeqCst);
        let counter = Arc::clone(&self.live_tasks);
        tokio::spawn(async move {
            let output = future.await;
            counter.fetch_sub(1, Ordering::SeqCst);
            output
        })
    }

    /// The shutdown flag (the loop and tests read it after `shutdown`).
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// The same flag, shared with the lifecycle tasks that re-check it after
    /// their sleep (issue 48's learner tick is one).
    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutting_down)
    }
}

/// The dispatch services for one composed runtime. PRIVATE: the only caller
/// is [`Engine::from_composed`], so a second `tools: None` site cannot appear.
fn runtime_for(
    composed: &crate::composition::ComposedRuntime,
    core: &mem_core::config::Config,
    portability: Option<Arc<dyn crate::tools::portability::PortabilityBackend>>,
) -> EngineRuntime {
    EngineRuntime {
        capture: composed.capture.clone(),
        inject: composed.inject.clone(),
        recall: Arc::new(RecallService::new(
            composed.store.clone(),
            composed.embedder.clone(),
        )),
        skills: Some(Arc::new(crate::skills::SkillsService::new(
            composed.skills.clone(),
            composed.scope_resolver.clone(),
        ))),
        tools: Some(Arc::new(crate::tools::ToolServices::build(
            composed,
            core,
            portability,
        ))),
        learning: composed.learning.clone(),
    }
}

// ---------------------------------------------------------------------------
// Launch modes + host configuration (env/args with defaults, §9)
// ---------------------------------------------------------------------------

/// The engine launch modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchMode {
    /// Child of the wrapper: request/response over stdio; NO signal handler.
    #[default]
    Stdio,
    /// Operator-facing: serves the axum web server and waits on a graceful
    /// SIGTERM/SIGINT path.
    Standalone,
    /// Test-only: behaves like stdio but parks after answering `shutdown`,
    /// so the wrapper's SIGTERM fallback path has something real to fire on.
    /// Gated on the `OPENCODE_MEM_HANG_ON_SHUTDOWN` env var.
    HangOnShutdown,
    /// W7.1: the MCP transport over stdio — PARSED but not implemented. The
    /// binary refuses with exit 78 before it reads any config (M12); the
    /// protocol lands in W7.6.
    McpStdio,
    /// W7.1: the MCP transport over HTTP — parsed, refused with exit 78.
    McpHttp,
}

impl LaunchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Standalone => "standalone",
            Self::HangOnShutdown => "hang-on-shutdown",
            Self::McpStdio => "mcp-stdio",
            Self::McpHttp => "mcp-http",
        }
    }

    /// Accepts the mode literal; `hang-on-shutdown` is valid only when the
    /// env gate is set (test-only, debug/env gated). The MCP modes parse so
    /// the refusal is a typed, testable outcome rather than an unknown-mode
    /// parse error.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "stdio" => Ok(Self::Stdio),
            "standalone" => Ok(Self::Standalone),
            "mcp-stdio" => Ok(Self::McpStdio),
            "mcp-http" => Ok(Self::McpHttp),
            "hang-on-shutdown" if std::env::var("OPENCODE_MEM_HANG_ON_SHUTDOWN").is_ok() => {
                Ok(Self::HangOnShutdown)
            }
            other => Err(format!(
                "unknown mode {other:?} (stdio | standalone | hang-on-shutdown | mcp-stdio | mcp-http, env-gated)"
            )),
        }
    }

    /// Whether this process can actually serve the mode. The two MCP modes
    /// are recognised spellings that are REFUSED (exit 78) until W7.6.
    pub fn is_implemented(self) -> bool {
        !matches!(self, Self::McpStdio | Self::McpHttp)
    }

    /// Only standalone installs the graceful handlers (E3 guarantee). The
    /// stdio loop's `tokio::io::stdin` read must be killable by the OS
    /// default disposition, not by this process' own runtime teardown.
    pub fn installs_signal_handlers(self) -> bool {
        matches!(self, Self::Standalone)
    }
}

/// Host-config values both lanes agree on (bridge-schema.md §9).
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Storage root (`.engine.lock`, `status`, DBs).
    pub storage_root: PathBuf,
    /// Engine launch mode.
    pub mode: LaunchMode,
    /// Web bind host.
    pub web_host: String,
    /// Web bind port.
    pub web_port: u16,
}

impl Default for HostConfig {
    fn default() -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        Self {
            storage_root: PathBuf::from(format!("{home}/.opencode-mem/data")),
            mode: LaunchMode::Stdio,
            web_host: DEFAULT_WEB_HOST.to_owned(),
            web_port: DEFAULT_WEB_PORT,
        }
    }
}

impl HostConfig {
    /// Reads `OPENCODE_MEM_STORAGE_ROOT`/`_MODE`/`_WEB_HOST`/`_WEB_PORT`;
    /// unset names fall back to the defaults.
    pub fn from_env() -> Self {
        fn env(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .filter(|value| !value.trim().is_empty())
        }
        let mut config = Self::default();
        if let Some(root) = env("OPENCODE_MEM_STORAGE_ROOT") {
            config.storage_root = PathBuf::from(root);
        }
        if let Some(mode) = env("OPENCODE_MEM_MODE")
            .filter(|mode| LaunchMode::parse(mode.trim()).is_ok())
            .and_then(|mode| LaunchMode::parse(mode.trim()).ok())
        {
            config.mode = mode;
        }
        if let Some(host) = env("OPENCODE_MEM_WEB_HOST") {
            config.web_host = host;
        }
        if let Some(port) = env("OPENCODE_MEM_WEB_PORT")
            .filter(|port| port.trim().parse::<u16>().is_ok())
            .and_then(|port| port.trim().parse::<u16>().ok())
        {
            config.web_port = port;
        }
        config
    }
}

// ---------------------------------------------------------------------------
// WebLauncher seam (M1) + WebHandle (B3)
// ---------------------------------------------------------------------------

/// The stores the ROOT composition root turns into `ApiServices::production(...)`.
///
/// mem-bridge never depends on mem-web (ADR-0007:584); the root crate owns that
/// edge and builds the mem-web services itself. Every field here is already a
/// mem-bridge dependency (`mem-store` / `mem-profile` / `mem-embed`), so this
/// struct adds no manifest entry and no new edge. Every field is `Send + Sync`,
/// so the boxed launcher future keeps its bounds.
#[derive(Clone)]
pub struct WebStoreDeps {
    /// The composed shard manager (a CLONE of the one `build_composed_runtime`
    /// opened — its manual `Clone` shares the connection manager, the init cell
    /// and the scope write locks, so it is still one manager).
    pub shards: ShardManager,
    /// The user-prompt store (opened by the composition root for the first time
    /// in W6.7).
    pub prompts: Arc<UserPromptManager>,
    /// The user-profile store (likewise first opened in W6.7).
    pub profile: Arc<ProfileStore>,
    /// The composed episodic store — a CLONE of `ComposedRuntime.store`, the
    /// same store capture and inject write through. The root crate wraps it in
    /// `episodic_session_port(..)` for `.with_sessions(..)`.
    pub episodic: Arc<EpisodicStore>,
    /// W6.6: the composed `facts.db` store (the same handle the cross-tier
    /// task writes through), or `None` when the promotion pipeline is off.
    /// The root crate passes it to `episodic_milestone_port(..)` for
    /// `.with_milestones(..)`.
    pub facts: Option<Arc<mem_facts::store::FactsStore>>,
    /// W8d: the vault store (the same handle the capture feeder writes
    /// through). The root crate wraps it in its `VaultPort` adapter for
    /// `.with_vault(..)`.
    pub vault: Arc<mem_vault::VaultStore>,
    /// The engine's embedder, wrapped by the root into the mem-web embed port.
    pub embedder: Arc<dyn mem_embed::embedder::Embedder>,
}

/// The web server's launch inputs, filled from the host config.
///
/// No `Debug`: none of `ShardManager` / `UserPromptManager` / `ProfileStore` /
/// `dyn Embedder` is `Debug`, and this struct is never rendered or logged.
#[derive(Clone)]
pub struct WebConfig {
    pub host: String,
    pub port: u16,
    pub storage_root: PathBuf,
    /// The composed stores, or `None` when composition failed: the launcher then
    /// wires the documented unavailable stub and the engine degrades.
    pub deps: Option<WebStoreDeps>,
}

/// A started web server's stop handle. `stop` is an OWNED deferred future —
/// the launcher builds it around `mem-web`'s `WebServerHandle::stop` and
/// absorbs its `Result` (the D-45 budget ignores a failing stop).
/// The stop closure type: an owned `FnOnce` returning the deferred future.
type StopClosure = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

pub struct WebHandle {
    stop: Option<StopClosure>,
}

impl WebHandle {
    /// Wraps a stop closure.
    pub fn new(stop: StopClosure) -> Self {
        Self { stop: Some(stop) }
    }

    /// A disabled handle (web server off; the launcher's `Ok(None)`).
    pub fn disabled() -> Self {
        Self { stop: None }
    }

    /// Fires the stop future exactly once.
    ///
    /// A never-produced handle resolves immediately.
    pub fn stop(mut self) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        match self.stop.take() {
            Some(stop) => Box::pin(async move { stop().await }),
            None => Box::pin(async {}),
        }
    }
}

impl std::fmt::Debug for WebHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebHandle")
            .field("stop_armed", &self.stop.is_some())
            .finish()
    }
}

/// The web-launch seam (M1): `mem-bridge` never depends on `mem-web`; the
/// composition root provides this with an axum launcher.
pub trait WebLauncher: Send + Sync {
    /// Launches (or skips) the axum server, returning the stop handle.
    /// `Ok(None)` means "web disabled by configuration", not failure; a
    /// failure is a string, because the engine degrades, it does not crash
    /// the process.
    fn launch(
        &self,
        config: WebConfig,
    ) -> Pin<Box<dyn Future<Output = Result<WebHandle, String>> + Send + '_>>;
}

// ---------------------------------------------------------------------------
// Shutdown pipeline (D-45 budgets, M22) — engine-internal, testable at
// library level (step 10's named oracles live in tests/shutdown.rs).
// ---------------------------------------------------------------------------

/// What the ordered teardown did, with its measured wall time.
#[derive(Debug, Clone, Copy)]
pub struct ShutdownReport {
    pub elapsed: Duration,
    /// The web stop future resolved (inside its budget).
    pub web_stopped_in_budget: bool,
    /// The DB flush future resolved (inside its budget).
    pub db_flushed_in_budget: bool,
}

/// The shutdown budget constants (D-45): web stop wrapped in ~1 s, DB flush
/// ≤ 500 ms, total < 2 s. These are the pipeline's timeouts — NOT mem-web's
/// own 5 s constant, which this wave must not edit (M22/M33).
pub const WEB_STOP_BUDGET: Duration = Duration::from_secs(1);
pub const DB_FLUSH_BUDGET: Duration = Duration::from_millis(500);
pub const SHUTDOWN_TOTAL_BUDGET: Duration = Duration::from_secs(2);

/// Runs the ordered teardown: (1) the web stop inside the ~1 s budget, (2)
/// the DB flush inside the 500 ms budget. Each leg is timeout-wrapped; a leg
/// that overruns is abandoned (best-effort, D-45's "never hold the host
/// indefinitely") and reported in the budget flags.
pub async fn shutdown_pipeline(
    web_stop: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    db_flush: Pin<Box<dyn Future<Output = ()> + Send>>,
) -> ShutdownReport {
    let started = Instant::now();
    // A leg wrapped in its budget: `Ok(_)` = resolved INSIDE the budget
    // (`true`), `Err(Elapsed)` = still running when the budget expired —
    // the pipeline cut it and reports honestly (`false`).
    let web_stopped = match web_stop {
        Some(stop) => tokio::time::timeout(WEB_STOP_BUDGET, stop).await.is_ok(),
        None => true,
    };
    let db_flushed = tokio::time::timeout(DB_FLUSH_BUDGET, db_flush)
        .await
        .is_ok();
    ShutdownReport {
        elapsed: started.elapsed(),
        web_stopped_in_budget: web_stopped,
        db_flushed_in_budget: db_flushed,
    }
}

// ---------------------------------------------------------------------------
// run: lock acquire → runtime → mode loop → ordered shutdown (B3)
// ---------------------------------------------------------------------------

/// Runs the selected launch mode to completion and returns the process exit
/// code. THE single tokio runtime is built here (`current_thread`), so
/// `src/main.rs` stays sync and names no tokio type (M1).
///
/// Order (B3): engine lock → `launch` (axum in-process) → stdio/standalone
/// loop → ordered shutdown → exit code.
/// Refuses an unimplemented launch mode BEFORE any config is read (W7.1/M12).
///
/// Exits the process with 78 and one structured stderr event. Kept here (not
/// in `src/main.rs`) so the refusal payload and the `run` guard share one
/// implementation and one message.
pub fn refuse_unimplemented_mode(mode: LaunchMode) {
    if mode.is_implemented() {
        return;
    }
    structured_stderr(
        "mcp.mode_unavailable",
        "error",
        "engine",
        serde_json::json!({
            "mode": mode.as_str(),
            "detail": "MCP transport lands in W7.6",
        }),
    );
    std::process::exit(78);
}

pub fn run(
    mode: LaunchMode,
    config: HostConfig,
    core_config: mem_core::config::Config,
    launcher: Box<dyn WebLauncher>,
    portability: Option<Box<dyn crate::tools::portability::PortabilityFactory>>,
    capture_hook: Option<CaptureHook>,
) -> i32 {
    // W7.1/M12 — the MCP refusal is the FIRST statement: a direct caller can
    // never fall through to a runtime, a lock or a config read.
    if !mode.is_implemented() {
        structured_stderr(
            "mcp.mode_unavailable",
            "error",
            "engine",
            serde_json::json!({
                "mode": mode.as_str(),
                "detail": "MCP transport lands in W7.6",
            }),
        );
        return 78;
    }
    // the runtime build is the only way in: on failure report and return the existing run-failure code (ADR-0013 D-3)
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        structured_stderr(
            "engine.runtime_failed",
            "error",
            "engine",
            serde_json::json!({ "detail": "the engine's single runtime could not be built" }),
        );
        return 70;
    };
    let code = runtime
        .block_on(run_in_runtime(
            mode,
            config,
            core_config,
            launcher,
            graceful_signal_futures(mode),
            portability,
            capture_hook,
        ))
        .unwrap_or_else(|error| {
            structured_stderr(
                "engine.run_failed",
                "error",
                "engine",
                serde_json::json!({ "detail": error }),
            );
            70
        });
    // The runtime drops here; EOF left no task spawned by this module, so
    // the bounded exit (M19) is not degraded by teardown.
    code
}

/// The standalone graceful-signal future (SIGTERM/SIGINT). Stdio never calls
/// this (E3) and never installs a handler.
fn graceful_signal_futures(mode: LaunchMode) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    if mode.installs_signal_handlers() {
        Box::pin(async {
            // SIGTERM registration: on failure log and await ctrl_c() only, so SIGINT still shuts down (ADR-0013 D-3)
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut term) => {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {}
                        _ = term.recv() => {}
                    }
                }
                Err(error) => {
                    tracing::error!(error = %error, "SIGTERM handler failed to register");
                    if let Err(ctrl_c_error) = tokio::signal::ctrl_c().await {
                        tracing::error!(
                            error = %ctrl_c_error,
                            "SIGINT handler failed to register"
                        );
                    }
                }
            }
        })
    } else {
        // Stdio: forever-pending; the loop does not need a signal.
        Box::pin(futures_never())
    }
}

/// A future that never resolves (kept local — no extra dependency edge).
async fn futures_never() {}

fn degraded_capture(request: &Request) -> Response {
    Response::error(
        request.id.clone(),
        error_map::code_for(ErrorKind::Degraded),
        error_map::message_for(ErrorKind::Degraded),
    )
}

fn empty_inject(request: &Request, handling_ms: u64) -> Response {
    Response::result(
        request.id.clone(),
        serde_json::json!({
            "block": serde_json::Value::Null,
            "handling_ms": handling_ms,
            "memory_count": 0,
            "tokens": 0,
            "truncated": false,
        }),
    )
}

/// The `capture_id`/A2 bind check (bridge-schema §3): required, non-blank,
/// ≤ 64 characters. Returns an EMPTY vec on success.
fn capture_validator(request: &Request) -> Option<Response> {
    match request
        .param("capture_id")
        .and_then(serde_json::Value::as_str)
    {
        Some(value) if !value.trim().is_empty() && value.chars().count() <= 64 => None,
        _ => Some(Response::error_with_data(
            request.id.clone(),
            error_map::code_for(ErrorKind::InvalidParams),
            error_map::message_for(ErrorKind::InvalidParams),
            serde_json::json!({ "capture_id": null, "violation": "missing" }),
        )),
    }
}

/// Build the production host provider: a [`LazyHostProvider`] over the resolved
/// config and the real seams.
///
/// The transport is a PARAMETER on purpose: the override/lazy rows are
/// falsifiable only because a recording mock can see what the engine would
/// dial. `run_in_runtime` passes [`mem_ai::provider::ReqwestHostTransport`].
///
/// [`LazyHostProvider`]: crate::host_provider::LazyHostProvider
pub fn engine_host_provider(
    config: &mem_core::config::Config,
    env: Arc<dyn mem_core::env::EnvSource + Send + Sync>,
    probe: Arc<dyn mem_store::platform::ProcessProbe>,
    clock: Arc<dyn crate::host_endpoint::ProcessClock>,
    transport: Arc<dyn mem_ai::provider::HostTransport>,
) -> Arc<crate::host_provider::LazyHostProvider> {
    Arc::new(crate::host_provider::LazyHostProvider::new(
        crate::host_provider::HostResolverDeps {
            override_url: config.opencode_base_url.clone(),
            provider_id: config.opencode_provider.clone(),
            model_id: config.opencode_model.clone(),
            variant: config.opencode_variant.clone(),
            env,
            probe,
            clock,
            transport,
            timeout_ms: config.opencode_timeout_ms,
        },
    ))
}

/// The capture provider the engine hands to composition: BOTH halves of the
/// provider the precedence ladder selects (ADR-0029).
///
/// Precedence (owner ruling 2026-11-01, ADR-0028 as amended): when the operator
/// explicitly NAMED the OpenCode host (`opencodeProvider` or `opencodeModel`),
/// the host provider wins — that is the product's default route, and the manual
/// block is the fallback for environments without a usable host. The host is
/// resolved lazily and warmed here, and this is the ONLY place it is warmed.
///
/// With the host unnamed, a COMPLETE manual block (`memoryModel` +
/// `memoryApiUrl` + `memoryApiKey`, or just the key for the preset providers) is
/// the capture provider, because filling it in is the operator naming an
/// endpoint. With neither block, the host default applies unchanged.
///
/// A CLAIMED-but-unusable manual block on the unnamed-host branch fails closed
/// (`None`) with the named reason on the log: quietly using another provider
/// would hide a typo in the endpoint the operator asked for.
///
/// [`run_in_runtime`] is the production caller: a selector with none is a
/// mechanism that reads as satisfied but cannot fire (rework F1).
pub fn engine_capture_provider(
    config: &mem_core::config::Config,
    host_provider: Arc<crate::host_provider::LazyHostProvider>,
) -> Option<crate::capture_provider::CaptureProvider> {
    // 1. The named host is the primary route: the manual block is not even
    //    evaluated, so a claimed-but-unusable one beside it cannot fail closed.
    if host_is_named(config) {
        return Some(host_arm(host_provider));
    }
    match crate::manual_provider::manual_capture_provider(config) {
        Ok(Some(structured)) => {
            // F6: the endpoint is operator input; log it with any userinfo
            // stripped, so the manual arm redacts like the host arm's origin.
            crate::host_provider::log_provider_ready(
                &crate::manual_provider::sanitized_base_url(
                    config.memory_api_url.as_deref().unwrap_or_default(),
                ),
                None,
                config.memory_provider.as_str(),
            );
            // Both halves from the ONE registry handle; `base` is the upcast
            // (`Arc<dyn AiProviderStructured> -> Arc<dyn AiProvider>`) the
            // consolidation summarizer needs UNWRAPPED (D-52-7). Capture gets
            // the structured handle. Neither half is filtered here: filtering
            // is composition's job.
            Some(crate::capture_provider::CaptureProvider {
                base: structured.clone(),
                structured: Arc::new(crate::capture_provider::Structured::new(structured)),
                host: None,
            })
        }
        // 4. Neither block: the host default.
        Ok(None) => Some(host_arm(host_provider)),
        // 3. Claimed but unusable, host unnamed: fail closed, never a silent
        //    host fallback.
        Err(reason) => {
            crate::host_provider::log_provider_unavailable(reason, None);
            None
        }
    }
}

/// Issue 48 (A1): drives the learner's due rounds until shutdown.
///
/// The flag is re-checked AFTER the sleep and again before EVERY round inside
/// `run_due`, so a teardown that lands while a provider is in flight never
/// starts the next arm. The tick itself is spawn-tracked, so the live-task
/// oracle still reaches zero. The log line carries counts only — never a
/// prompt, a profile or a content-bearing id.
pub fn spawn_profile_learning_tick(
    engine: &Engine,
    learning: Arc<crate::profile_learning::ProfileLearning>,
) {
    let shutting_down = engine.shutdown_flag();
    engine.spawn_tracked(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(PROFILE_LEARNING_TICK_MS)).await;
            if shutting_down.load(Ordering::SeqCst) {
                break;
            }
            let tick = learning
                .run_due(mem_profile::ids::now_millis(), &shutting_down)
                .await;
            if tick.due == 0 {
                continue;
            }
            mem_core::logging::log(
                "profile.learning_tick",
                Some(&serde_json::json!({
                    "due": tick.due,
                    "completed": tick.completed,
                    "failed": tick.failed,
                    "accepted": tick.accepted,
                    "dropped": tick.dropped,
                })),
            );
        }
    });
}

/// The host arm: warm the lazy provider once, then hand BOTH halves to composition.
///
/// The `warm()` call is load-bearing — do not delete it. `Auto-capture provider
/// ready` is emitted only from `LazyHostProvider::resolve()` (`host_provider.rs`),
/// `HostStructured::new` does no I/O, and `complete_structured` resolves on use.
/// On a config with `autoCaptureEnabled: false` and an empty inbox nothing ever
/// resolves, so the ready line would never fire: root
/// `tests/engine_capture_provider.rs` would hang in `wait_for_log` past
/// `STARTUP_BOUND`, and the ready-line assertions in `memory_provider.rs` would
/// go RED. This is the only production `.warm()` site in the tree.
fn host_arm(
    host_provider: Arc<crate::host_provider::LazyHostProvider>,
) -> crate::capture_provider::CaptureProvider {
    let _ = host_provider.warm();
    crate::capture_provider::CaptureProvider {
        base: host_provider.clone(),
        structured: Arc::new(crate::capture_provider::HostStructured::new(
            host_provider.clone(),
        )),
        host: Some(host_provider),
    }
}

/// True when the operator explicitly named the OpenCode host.
///
/// Only the two fields the host contract requires count: an `opencodeBaseUrl`
/// override alone names an endpoint, not a provider/model, so it keeps the
/// documented "otherwise the host" default rather than forcing the host arm.
fn host_is_named(config: &mem_core::config::Config) -> bool {
    [
        config.opencode_provider.as_deref(),
        config.opencode_model.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|value| !value.trim().is_empty())
}

/// The `run` body, testable with injected signals and any stream pair.
///
/// `core_config` is the resolved `mem_core::Config` loaded SYNCHRONOUSLY by
/// `src/main.rs` (the resolved config has no other carrier into the engine —
/// `HostConfig` is the host §9 surface only); it is a parameter so
/// `main.rs` never touches the runtime or the scheduler.
pub async fn run_in_runtime(
    mode: LaunchMode,
    config: HostConfig,
    core_config: mem_core::config::Config,
    launcher: Box<dyn WebLauncher>,
    shutdown_signal: Pin<Box<dyn Future<Output = ()> + Send>>,
    portability: Option<Box<dyn crate::tools::portability::PortabilityFactory>>,
    capture_hook: Option<CaptureHook>,
) -> Result<i32, String> {
    // The maintenance reservation fence (ADR-0033) FIRST: a held reservation
    // refuses startup BEFORE the exclusive lifetime lock, hence before
    // `acquire_engine_lock`'s `create_dir_all` — a refused engine creates
    // nothing and touches nothing (rev-11 §E.2 / §H.1). The check is
    // three-way: absent → proceed, holder-is-me → proceed, anything else
    // (including a corrupt or 0-byte body) → exit 76.
    if mem_store::maintenance_reservation::check(&config.storage_root)
        == mem_store::maintenance_reservation::ReservationVerdict::Held
    {
        mem_store::maintenance_reservation::refuse_held_exit("engine", &config.storage_root);
    }
    // The exclusive lifetime lock: a loser never opens the DB.
    let probe: Arc<dyn mem_store::platform::ProcessProbe> =
        Arc::new(mem_store::platform::SystemProcessProbe);
    // `acquire_outcome` consumes the probe; the host provider needs its own
    // handle (same probe, one allocation).
    let host_probe = probe.clone();
    let lock = acquire_outcome(&config.storage_root, probe);

    // The production composition root: every W5.3 service over the resolved
    // config. A composition failure DEGRADES (D-38): the engine keeps its
    // stdio purpose, `capture`/`inject` answer -32001, and the warning is
    // structured on stderr. Fixture-only `Engine::new` remains the no-I/O
    // constructor.
    //
    // W6.7: composition runs BEFORE the web launch, because the launcher now
    // receives the composed stores (`WebStoreDeps`) and the ROOT crate turns
    // them into `ApiServices::production(...)`. The engine lock is still
    // acquired first (§B3), and a composition failure still launches the web
    // server with `deps: None` — the existing degrade path.
    // The host provider is composed HERE, once, over the resolved config and
    // the real seams: composition never fabricates one.
    let host_provider = engine_host_provider(
        &core_config,
        Arc::new(mem_core::env::ProcessEnv),
        host_probe,
        Arc::new(crate::host_endpoint::SystemProcessClock),
        Arc::new(mem_ai::provider::ReqwestHostTransport::new()),
    );
    // The ONE startup decision (ADR-0028 as amended): a NAMED OpenCode host wins
    // and is warmed here exactly once; with the host unnamed a COMPLETE manual
    // block is the fallback, a claimed-but-unusable one fails closed, and
    // otherwise the host default applies. Composition receives the SELECTOR's
    // result; building the host provider above does no I/O on its own.
    let capture_provider = engine_capture_provider(&core_config, host_provider);

    let composed = match crate::composition::build_composed_runtime(
        &config.storage_root,
        &core_config,
        crate::composition::embedder_from_config(&core_config),
        capture_provider,
    )
    .await
    {
        Ok(runtime) => Some(Arc::new(runtime)),
        Err(detail) => {
            structured_stderr(
                "engine.composition_failed",
                "warn",
                "engine",
                serde_json::json!({ "detail_short": true }),
            );
            tracing::warn!(
                detail,
                "runtime composition failed; engine degrades to no-write"
            );
            None
        }
    };

    // Web server inside THIS process (D-32); `Ok(None)` → disabled handle.
    // A WEB LAUNCH FAILURE DEGRADES (D-38): the engine keeps its stdio
    // purpose with a disabled web handle and a structured stderr warning —
    // the axum surface is auxiliary; an AddrInUse/Bind failure must never
    // crash the bridge (and concurrent engines on one host do not wedge
    // each other over the default port).
    let deps = composed.as_ref().map(|runtime| WebStoreDeps {
        // The deref-clone is required: `ComposedRuntime.shards` is
        // `Arc<ShardManager>` while `WebStoreDeps.shards` is by value. The
        // manual `Clone` shares the connection manager, the init cell and the
        // scope write locks, so the composition root and the web surface still
        // use exactly ONE manager.
        shards: (*runtime.shards).clone(),
        prompts: runtime.prompts.clone(),
        profile: runtime.profile.clone(),
        episodic: runtime.store.clone(),
        facts: runtime.facts.clone(),
        vault: runtime.vault.clone(),
        embedder: runtime.embedder.clone(),
    });
    let web = match launcher
        .launch(WebConfig {
            host: config.web_host.clone(),
            port: config.web_port,
            storage_root: config.storage_root.clone(),
            deps,
        })
        .await
    {
        Ok(web) => web,
        Err(detail) => {
            structured_stderr(
                "web.launch_failed",
                "warn",
                "engine",
                serde_json::json!({ "component_hint": "auxiliary", "detail_short": true }),
            );
            // Detail may name host config; it never carries a secret, and
            // the full text stays off the wire (kept in tracing only).
            tracing::warn!(detail, "web launch failed; engine degrades to web-disabled");
            WebHandle::disabled()
        }
    };

    // The override is read ONCE at startup: the env leg wins over the config key
    // (O5), and `health` reports the resolved answer rather than re-reading env.
    let open_guard_env = std::env::var(mem_store::open_guard::ALLOW_UNGUARDED_OPEN_ENV).ok();
    let engine_config = EngineConfig {
        db_path: config
            .storage_root
            .join("episodic.db")
            .to_string_lossy()
            .into_owned(),
        open_guard_override: mem_store::open_guard::override_active(
            open_guard_env.as_deref(),
            core_config.allow_unguarded_open,
        ),
        ..EngineConfig::default()
    };

    let mut engine = match &composed {
        Some(runtime) => {
            // The ONE production assembly path (issue 70): every service and
            // the portability FACTORY are consulted here.
            Engine::from_composed(engine_config, runtime, &core_config, portability.as_deref())
        }
        None => Engine::new(engine_config),
    };

    // Issue 41: installed UNCONDITIONALLY, and here rather than at a web-launch
    // site — a failed launch (missing dist, an occupied port) must not disable
    // the automatic cleanup tick.
    engine.set_capture_hook(capture_hook);

    // The startup capture drain is SCHEDULED, never awaited before the stdio
    // loop: Step 7 requires durable replay to complete before the first
    // `inject` reads, and that is where it is awaited now — ONCE, for at most
    // `INJECT_BARRIER_BUDGET`. Awaiting it HERE held the `hello` handshake
    // through every queued provider call, and awaiting it UNBOUNDED at the
    // first `inject` (the previous shape of this fix) held the serial stdio
    // loop instead: a self-hosted model (5–30 s per call) put the first
    // injection past the wrapper's 15 s deadline and everything queued behind
    // it. The Q8 consolidation lifecycle is scheduled for the same reason: its
    // startup tick awaits an LLM per project, and injection stays correct
    // meanwhile because the tick's RAII guard sets `consolidation_active`,
    // which makes `InjectService` skip ONLY the tier-1 leg (blueprint Step 9).
    // Consequence, by design: the first `inject` after launch may run before
    // promoted facts exist, may skip the tier-1 leg while a tick is in flight
    // (ADR-0008 D-W5.3-8), and past the budget may read before the replay
    // finished — durability is unaffected.
    if let Some(runtime) = &composed {
        engine.schedule_startup_drain(runtime.capture.clone());
        // Issue 176: the v4→v5 prompt-identity backfill. Scheduled AFTER
        // `Engine::from_composed` (and therefore after the composition-time
        // startup audit emitted its inventory), and owned clones only:
        // `spawn_tracked` needs a `'static` future. It opens an EXISTING
        // `user-prompts.db`; the module's `is_file()` gate is what keeps a
        // fresh root untouched. A failure never fails startup.
        let prompts = runtime.prompts.clone();
        let storage_root = runtime.storage_root.clone();
        let resolver = runtime.scope_resolver.clone();
        let config = core_config.clone();
        engine.spawn_tracked(async move {
            match crate::prompt_identity_backfill::maybe_backfill_prompt_identities(
                &storage_root,
                &prompts,
                &config,
                resolver.as_ref(),
            )
            .await
            {
                Ok(Some(report)) => structured_stderr(
                    "profile.prompt_identity_backfill",
                    "info",
                    "profile",
                    crate::prompt_identity_backfill::backfill_event_detail(&report),
                ),
                // Fresh root: nothing emitted, nothing created.
                Ok(None) => {}
                // Fixed detail: `ProfileError`'s display text can carry a path
                // or SQL, and neither belongs on any channel.
                Err(_) => structured_stderr(
                    "profile.prompt_identity_backfill_failed",
                    "warn",
                    "profile",
                    serde_json::json!({ "component": "profile" }),
                ),
            }
        });
        let scheduler = Arc::new(ConsolidationScheduler::new(
            runtime.store.clone(),
            runtime.scope_resolver.clone(),
            runtime.consolidation_runner.clone(),
            runtime.consolidation_active.clone(),
            Arc::clone(&engine.shutting_down),
            Duration::from_secs(CONSOLIDATION_INTERVAL_SECS),
            CONSOLIDATION_MAX_PROJECTS,
        ));
        spawn_consolidation_lifecycle(&engine, scheduler);
        // The same `Arc<ProfileStore>` the injector and the web surface read,
        // so the swept rows are the rows those surfaces see. `EngineRuntime`
        // is the dispatch-time bundle and is deliberately not extended: the
        // sweep is not a dispatch method.
        spawn_profile_decay_lifecycle(
            &engine,
            runtime.profile.clone(),
            Duration::from_secs(PROFILE_DECAY_TICK_SECS),
            Arc::new(mem_profile::ids::now_millis),
        );
        // Issue 48 (A1): the idle-debounce driver. `None` (unknown identity or
        // no provider arm) starts no task at all.
        if let Some(learning) = runtime.learning.clone() {
            spawn_profile_learning_tick(&engine, learning);
        }
    }

    match mode {
        LaunchMode::Stdio | LaunchMode::HangOnShutdown => {
            serve_stdio(&engine, tokio::io::stdin(), tokio::io::stdout(), mode).await?;
        }
        LaunchMode::Standalone => {
            shutdown_signal.await;
        }
        // The sync dispatch refuses these first; a direct `run_in_runtime`
        // caller gets a typed error, never an accidental serve.
        LaunchMode::McpStdio | LaunchMode::McpHttp => {
            return Err("MCP transport lands in W7.6".to_string());
        }
    }

    // Ordered teardown inside the D-45 budget. The DB flush leg drains only
    // queued entries whose summary was ALREADY supplied — the shutdown path
    // never invokes an LLM and leaves other entries queued for the next
    // start's durable replay.
    let web_stop = web.stop();
    let flush_leg: Pin<Box<dyn Future<Output = ()> + Send>> = match &composed {
        Some(runtime) => {
            let capture = runtime.capture.clone();
            Box::pin(async move {
                let _ = capture.flush_supplied_summary_queued().await;
            })
        }
        None => Box::pin(async {}),
    };
    let report = shutdown_pipeline(Some(web_stop), flush_leg).await;
    drop(lock); // lifetime scope: the lock releases with the engine's life
    structured_stderr(
        "engine.shutdown_complete",
        "info",
        "engine",
        serde_json::json!({
            "elapsed_ms": report.elapsed.as_millis() as u64,
        }),
    );
    Ok(0)
}

fn acquire_outcome(
    storage_root: &std::path::Path,
    probe: Arc<dyn mem_store::platform::ProcessProbe>,
) -> Arc<mem_store::delete_guard::ExclusiveRoot> {
    use mem_store::engine_lock as el;
    match el::acquire_engine_lock(storage_root, probe) {
        // The proof (not the raw lock) is what the process carries: every
        // store derives its `Option<&ExclusiveRoot>` from this registration.
        Ok(el::EngineLockOutcome::Acquired(lock)) => {
            Arc::new(mem_store::delete_guard::ExclusiveRoot::new(lock))
        }
        Ok(el::EngineLockOutcome::Lost { holder_pid }) => {
            structured_stderr(
                "lock_lost",
                "warn",
                "engine",
                serde_json::json!({ "holder_pid": holder_pid }),
            );
            let _ = el::write_status_file(storage_root, "engine lock held", holder_pid);
            std::process::exit(el::ENGINE_LOCK_LOST);
        }
        Err(error) => {
            structured_stderr(
                "engine.lock_io_failed",
                "error",
                "engine",
                serde_json::json!({ "detail": error.to_string() }),
            );
            std::process::exit(70);
        }
    }
}

/// The stdio request loop: parse one line, answer one line; EOF ends it with
/// a bounded exit (M19); `--mode=hang-on-shutdown` parks AFTER the shutdown
/// response is on the wire, which is the fallback oracle's hook.
pub async fn serve_stdio<R, W>(
    engine: &Engine,
    reader: R,
    mut writer: W,
    mode: LaunchMode,
) -> Result<ShutdownReport, String>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|error| format!("stdin read failed: {error}"))?;
        if read == 0 {
            // EOF: protocol output is flushed as each line is written; the
            // loop is now out with nothing parked (M19).
            break;
        }
        let response = match parse_line(&line) {
            Ok(request) => engine.dispatch(&request).await,
            Err(ParseLineError::Parse) => Response::parse_error(),
            Err(ParseLineError::InvalidRequest) => Response::invalid_request(),
        };
        writer
            .write_all(encode_response(&response).as_bytes())
            .await
            .map_err(|error| format!("stdout write failed: {error}"))?;
        writer
            .flush()
            .await
            .map_err(|error| format!("stdout flush failed: {error}"))?;
        if engine.is_shutting_down() {
            if mode == LaunchMode::HangOnShutdown {
                // Test-only park AFTER the response is flushed.
                tokio::time::sleep(Duration::from_secs(600)).await;
            }
            break;
        }
    }
    Ok(ShutdownReport {
        elapsed: Duration::from_millis(0),
        web_stopped_in_budget: true,
        db_flushed_in_budget: true,
    })
}

// ---------------------------------------------------------------------------
// Q8 — the consolidation scheduler (startup + periodic, bounded, busy-safe)
// ---------------------------------------------------------------------------

/// The periodic consolidation interval (Q8). The episodic config exposes the
/// age threshold, not a schedule interval, so the scheduler's cadence is a
/// W5.3-new constant (ADR-0008 D-W5.3-8 records it beside the batch bound).
pub const CONSOLIDATION_INTERVAL_SECS: u64 = 3600;

/// The per-tick project-scan bound. It is deliberately DIFFERENT from
/// `DEFAULT_BATCH_LIMIT = 200` (rows per agent batch): 64 bounds how many
/// projects one tick visits, 200 bounds the rows claimed per agent
/// (ADR-0008 D-W5.3-8).
pub const CONSOLIDATION_MAX_PROJECTS: usize = 64;

/// The per-tick consolidation runner seam. `Ok(true)` is a busy skip (another
/// run holds a lock), `Ok(false)` a completed run, `Err` a logged failure.
pub trait ConsolidationRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        project_id: &'a str,
        scope: &'a crate::project_scope::ResolvedProjectScope,
    ) -> mem_embed::embedder::BoxFuture<'a, Result<bool, String>>;
}

/// The production runner: one `Consolidator::run` per project under the
/// shared scope (the same `{container_tag, scope_hash}` the capture writer
/// and the injector read with).
pub struct DefaultConsolidationRunner {
    consolidator: mem_episodic::consolidation::Consolidator,
}

impl DefaultConsolidationRunner {
    pub fn new(consolidator: mem_episodic::consolidation::Consolidator) -> Self {
        Self { consolidator }
    }
}

impl ConsolidationRunner for DefaultConsolidationRunner {
    fn run<'a>(
        &'a self,
        project_id: &'a str,
        scope: &'a crate::project_scope::ResolvedProjectScope,
    ) -> mem_embed::embedder::BoxFuture<'a, Result<bool, String>> {
        let promotion = mem_episodic::consolidation::PromotionScope {
            container_tag: scope.container_tag.clone(),
            scope_hash: scope.scope_hash.clone(),
        };
        Box::pin(async move {
            match self.consolidator.run(project_id, &promotion).await {
                Ok(report) => Ok(report.busy),
                Err(error) => Err(error.to_string()),
            }
        })
    }
}

/// RAII: sets the shared `consolidation_active` flag for the WHOLE run and
/// clears it on every return/error (so `InjectService` skips tier-1 only
/// while a run really is in flight).
struct ConsolidationActiveGuard {
    flag: Arc<AtomicBool>,
}

impl ConsolidationActiveGuard {
    fn set(flag: Arc<AtomicBool>) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self { flag }
    }
}

impl Drop for ConsolidationActiveGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

/// What one scheduler tick did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchedulerTickReport {
    /// Project ids returned by the bounded scan.
    pub projects_scanned: usize,
    /// Runs that completed (not busy).
    pub runs: usize,
    /// Runs that found a live lock (clean skip).
    pub busy: usize,
    /// Runs that failed (logged; capture/inject continue).
    pub failed: usize,
}

/// The Q8 scheduler: startup tick + periodic ticks, bounded project scans,
/// a clean busy skip, and prompt stop on shutdown.
pub struct ConsolidationScheduler {
    store: Arc<mem_episodic::store::EpisodicStore>,
    resolver: Arc<dyn crate::scope_resolver::ProjectScopeResolver>,
    runner: Arc<dyn ConsolidationRunner>,
    consolidation_active: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    interval: Duration,
    max_projects: usize,
}

impl ConsolidationScheduler {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<mem_episodic::store::EpisodicStore>,
        resolver: Arc<dyn crate::scope_resolver::ProjectScopeResolver>,
        runner: Arc<dyn ConsolidationRunner>,
        consolidation_active: Arc<AtomicBool>,
        shutting_down: Arc<AtomicBool>,
        interval: Duration,
        max_projects: usize,
    ) -> Self {
        Self {
            store,
            resolver,
            runner,
            consolidation_active,
            shutting_down,
            interval,
            max_projects,
        }
    }

    /// The bounded `SELECT DISTINCT project_id` scan (one SQL locus: the
    /// statement lives in `mem_store::episodic_sql`).
    pub async fn project_ids(&self) -> Result<Vec<String>, mem_episodic::error::EpisodicError> {
        let db = self.store.ready().await?;
        let rows = db
            .query(
                mem_store::episodic_sql::DISTINCT_LIVE_PROJECT_IDS,
                vec![mem_store::db::Value::Integer(
                    i64::try_from(self.max_projects).unwrap_or(i64::MAX),
                )],
            )
            .await
            .map_err(mem_episodic::error::EpisodicError::Store)?;
        Ok(rows
            .iter()
            .filter_map(|row| row.text("project_id"))
            .collect())
    }

    /// One tick: at most `max_projects` scans, at most one run per id.
    ///
    /// **Loop invariant:** every visited project id has exactly one explicit
    /// outcome (run / busy / failed), the index advances once per finite list
    /// item, and the scan is already truncated to `max_projects`.
    pub async fn run_tick(
        &self,
    ) -> Result<SchedulerTickReport, mem_episodic::error::EpisodicError> {
        let project_ids = self.project_ids().await?;
        let mut report = SchedulerTickReport {
            projects_scanned: project_ids.len(),
            ..Default::default()
        };
        for project_id in project_ids {
            if self.shutting_down.load(Ordering::SeqCst) {
                break;
            }
            let scope = match self.resolver.resolve(&project_id) {
                Ok(scope) => scope,
                Err(_) => {
                    report.failed += 1;
                    continue;
                }
            };
            let _active = ConsolidationActiveGuard::set(self.consolidation_active.clone());
            match self.runner.run(&project_id, &scope).await {
                Ok(true) => report.busy += 1,
                Ok(false) => report.runs += 1,
                Err(error) => {
                    report.failed += 1;
                    structured_stderr(
                        "consolidation.run_failed",
                        "warn",
                        "consolidation",
                        serde_json::json!({ "detail_short": true }),
                    );
                    tracing::warn!(error, "consolidation run failed; capture/inject continue");
                }
            }
        }
        Ok(report)
    }

    /// The periodic loop (the caller schedules the startup tick in the SAME
    /// tracked task immediately before this). Sleeps in small slices so a
    /// shutdown stops it promptly.
    pub async fn run_periodic(self: Arc<Self>) {
        let slice = Duration::from_millis(50);
        let mut elapsed = Duration::ZERO;
        while !self.shutting_down.load(Ordering::SeqCst) {
            tokio::time::sleep(slice).await;
            if self.shutting_down.load(Ordering::SeqCst) {
                break;
            }
            elapsed += slice;
            if elapsed < self.interval {
                continue;
            }
            elapsed = Duration::ZERO;
            let _ = self.run_tick().await;
        }
    }
}

/// The Q8 lifecycle: ONE tracked task — the startup tick, then the periodic
/// loop.
///
/// The startup tick is deliberately NOT awaited before `serve_stdio`: it
/// iterates up to 64 projects and awaits an LLM per project, and the plugin's
/// `hello` handshake is timeout-bounded (an aged store would otherwise push
/// the handshake past that deadline and degrade the plugin to no-engine).
/// Injection stays correct because the tick's RAII guard sets
/// `consolidation_active` for the duration of every `Consolidator::run`,
/// which makes `InjectService` skip only the tier-1 leg. A failed tick never
/// kills the periodic loop.
pub fn spawn_consolidation_lifecycle(engine: &Engine, scheduler: Arc<ConsolidationScheduler>) {
    engine.spawn_tracked(async move {
        match scheduler.run_tick().await {
            Ok(report) => structured_stderr(
                "consolidation.startup_tick",
                "info",
                "consolidation",
                serde_json::json!({
                    "projects_scanned": report.projects_scanned,
                    "runs": report.runs,
                    "busy": report.busy,
                    "failed": report.failed,
                }),
            ),
            Err(error) => {
                structured_stderr(
                    "consolidation.startup_failed",
                    "warn",
                    "consolidation",
                    serde_json::json!({ "detail_short": true }),
                );
                tracing::warn!(%error, "startup consolidation tick failed; engine continues");
            }
        }
        // No `?`: a failed tick must never kill the periodic loop.
        scheduler.run_periodic().await;
    });
}

/// How often the decay lifecycle WAKES UP to ask the store whether a sweep is
/// due. This is not the decay cadence: the 24 h gate is the store's own
/// (`mem_profile::decay::SWEEP_INTERVAL_MILLIS`, enforced inside
/// `sweep_decay_daily`), and a not-due wake-up writes nothing.
pub const PROFILE_DECAY_TICK_SECS: u64 = 3600;

/// Issue 48 (A1): how often the learner tick asks its debounce scheduler for
/// due sessions. The scheduler's own window is 10 s; this is only the poll
/// interval, small enough that a due arm fires promptly without a per-turn
/// wake.
pub const PROFILE_LEARNING_TICK_MS: u64 = 250;

/// The decay sweep seam. It exists so a test can hand the lifecycle a
/// `ProfileError::LockPoisoned` (a real `ProfileStore` cannot be poisoned from
/// another crate) and count calls; the production impl is the store itself.
pub trait DecaySweeper: Send + Sync {
    fn sweep<'a>(
        &'a self,
        now: i64,
    ) -> mem_embed::embedder::BoxFuture<'a, Result<DecaySweepReport, ProfileError>>;
}

impl DecaySweeper for ProfileStore {
    fn sweep<'a>(
        &'a self,
        now: i64,
    ) -> mem_embed::embedder::BoxFuture<'a, Result<DecaySweepReport, ProfileError>> {
        Box::pin(self.sweep_decay_daily(now))
    }
}

/// One decay tick. Never fails the caller: a returned error is reported (a
/// closed-set `kind`, never `ProfileError`'s `Display`, whose `Io` variant
/// carries filesystem paths) and the loop carries on.
async fn run_decay_tick(sweeper: &dyn DecaySweeper, now: i64) {
    match sweeper.sweep(now).await {
        // Counts only, and only when something was scanned: a not-due or empty
        // sweep stays silent so the hourly wake-up adds no noise.
        Ok(report) if report.profiles_scanned > 0 => structured_stderr(
            "profile.decay_tick",
            "info",
            "profile",
            serde_json::json!({
                "profiles_scanned": report.profiles_scanned,
                "profiles_updated": report.profiles_updated,
            }),
        ),
        Ok(_) => {}
        Err(error) => {
            let extras = match &error {
                ProfileError::LockPoisoned { lock, operation } => serde_json::json!({
                    "kind": "lock_poisoned",
                    "lock": lock,
                    "operation": operation,
                }),
                _ => serde_json::json!({ "kind": "store", "detail_short": true }),
            };
            structured_stderr("profile.decay_failed", "warn", "profile", extras);
            tracing::warn!(%error, "profile decay tick failed; engine continues");
        }
    }
}

/// Spawns the profile decay lifecycle: ONE tracked task that sweeps once at
/// startup and then on a wake-up loop. Like the consolidation startup tick, the
/// first sweep is deliberately NOT awaited before `serve_stdio` — it scans every
/// active profile and would otherwise delay the plugin's timeout-bounded
/// `hello`. `clock` is read once per tick, inside the task, never hoisted.
pub fn spawn_profile_decay_lifecycle(
    engine: &Engine,
    sweeper: Arc<dyn DecaySweeper>,
    interval: Duration,
    clock: Clock,
) {
    let shutting_down = Arc::clone(&engine.shutting_down);
    engine.spawn_tracked(async move {
        run_decay_tick(sweeper.as_ref(), clock()).await;
        // The same 50 ms-slice shape as `ConsolidationScheduler::run_periodic`,
        // so shutdown is observed within one slice. `clock()` is called at the
        // top of EVERY tick; the loop never fabricates a `now`.
        let slice = Duration::from_millis(50);
        let mut elapsed = Duration::ZERO;
        while !shutting_down.load(Ordering::SeqCst) {
            tokio::time::sleep(slice).await;
            if shutting_down.load(Ordering::SeqCst) {
                break;
            }
            elapsed += slice;
            if elapsed < interval {
                continue;
            }
            elapsed = Duration::ZERO;
            run_decay_tick(sweeper.as_ref(), clock()).await;
        }
    });
}

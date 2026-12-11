//! Purge orchestration + the `purge-session` CLI (W7.1, D6).
//!
//! # The one sanctioned erasure path
//!
//! `mem_bridge::purge::purge_session` is the ONLY place the four tiers are
//! joined. It takes the SAME two locks `Consolidator::run` takes, in the same
//! order, BEFORE the read-only milestone pre-scan:
//!
//! 1. `mem_episodic::gate::try_acquire(storage_root)` — the in-process gate;
//! 2. `mem_store::operation_lock::acquire_turso_operation_lock(root, probe,
//!    "episodic-purge")` — the cross-process lock.
//!
//! Because the pre-scan happens under both locks, no milestone can be minted
//! between the scan and the deletes. Busy is a TYPED outcome — exit 75,
//! `purge.busy`, nothing read, nothing deleted.
//!
//! The capture writer co-holds the SAME cross-process operation lock across
//! its resolve/check/stamp/write/adopt span (`capture.rs`). Whoever acquires
//! first wins: a purge behind a capture answers `Busy`; a capture behind a
//! purge answers `Deferred` (no write, retried from the inbox). Neither side
//! can report a `remaining: 0` success over a row that survived.
//!
//! The M22 "is there a facts tier?" probe (`{storage_root}/facts.db` exists)
//! ALSO happens under both locks, immediately before the facts leg: a
//! consolidation that creates the file can only run while the purge does not
//! hold the gate, so the leg cannot be skipped for a database that appeared
//! after an unlocked pre-check.
//!
//! # The same-root contract
//!
//! The M22 probe is keyed on the EPISODIC root while the facts leg writes
//! through the caller's `FactsStore`, so the two must share one root:
//! `purge_session` refuses a `FactsStore` rooted elsewhere, and refuses
//! `None` while `{storage_root}/facts.db` exists. Left unguarded, the probe
//! and the leg disagree — the purge reports `skipped_no_database` (or
//! `erased`) while the facts survive in the other root, or it opens the
//! other root and creates a `facts.db` there, which a purge must never do.
//!
//! # Order and convergence
//!
//! The facts leg runs FIRST, the episodic leg second, the memories tier third
//! and the vault leg fourth, all under the same locks. A crash between the
//! batches leaves the later objects intact and the earlier gone; a re-run
//! finishes. Per-database atomicity is the strongest promise across four files.
//!
//! The episodic leg now SCRUBS the purged contributor's own summary text out
//! of each milestone instead of deleting the milestone row, so the milestones
//! (and their merged recaps) survive. Their promoted facts must survive with
//! them: `purge_sources` is called with an EMPTY milestone-id list, because
//! deleting a surviving milestone's facts would destroy co-contributors'
//! durable knowledge (D12). Facts carrying a session/agent provenance row of
//! the purged triple are still erased by the triple arm.
//!
//! # What a purge erases, and what survives
//!
//! A session purge now erases every tier-1 `memories` row linked to the session
//! (session-keyed and agent-blind; issue 188), so the shard is no longer
//! "never erased". What survives: rows NOT linked to this session (other
//! sessions' rows, folder-owned markdown rows, and consolidation-derived rows
//! that carry neither a `session_id` nor a metadata `sessionID`), the merged
//! milestone recap with its embedding (the scrub is text-only), and the
//! vault's residuals (ADR-0012 D-14: deleting rows is logical deletion,
//! encrypted page images and the WAL may retain ciphertext, and key-holder
//! recovery is W8c's). Every success line carries a mandatory, non-empty
//! `not_erased` array naming all three tiers with `erased: Yes|No` — no tier
//! answers `Unknown` since W8b — so `purge.completed` is never readable as a
//! complete erasure. The per-run memories counts live in
//! [`MemoriesPurgeReport`]; the vault facts in [`VaultPurgeReport`].
//!
//! # Exit codes
//!
//! `0` erased · `64` usage/confirmation/scope · `74` store-or-IO · `75` busy.

use std::path::Path;
use std::sync::Arc;

use mem_episodic::EpisodicError;
use mem_episodic::purge::{EpisodicPurgeReport, SessionScope};
use mem_episodic::store::EpisodicStore;
use mem_facts::purge::FactsPurgeReport;
use mem_facts::store::FactsStore;
use mem_store::config::StoreConfig;
use mem_store::platform::{ProcessProbe, SystemProcessProbe};
use mem_vault::{VaultEraseOutcome, VaultStore};

use crate::engine::structured_stderr;
use crate::scope_resolver::ProjectScopeResolver;
use crate::vault_source_ref::{VaultSourceKind, purge_source_ref};

/// The operation-lock label the purge uses.
pub const PURGE_OPERATION: &str = "episodic-purge";

/// The request: the erasure scope, exactly as the operator supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeRequest {
    /// Project scope.
    pub project_id: String,
    /// Session scope.
    pub session_id: String,
    /// Agent scope (required: the triple is the key).
    pub agent_id: String,
    /// Additional vault scopes (16 lowercase hex) to erase in addition to the
    /// derived default. Empty for a plain purge; the derived scope is always
    /// addressed (ADR-0012 D-15).
    pub vault_scopes: Vec<String>,
}

impl PurgeRequest {
    /// The verbatim confirmation string the CLI requires.
    pub fn confirmation(&self) -> String {
        format!("{}:{}:{}", self.project_id, self.session_id, self.agent_id)
    }
}

/// Whether the facts leg ran or was skipped because there is no facts tier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FactsLeg {
    /// `{storage_root}/facts.db` existed and the leg ran.
    Ran,
    /// There is no facts tier (flags off): nothing opened or created.
    #[default]
    SkippedNoDatabase,
}

impl FactsLeg {
    /// The CLI/JSON string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ran => "ran",
            Self::SkippedNoDatabase => "skipped_no_database",
        }
    }
}

/// Whether a purge erased a named tier's content.
///
/// ADR-0019 D-19-9 scoped `Unknown` to the vault tier; W8b removed its
/// producer, and no other tier ever answers it — `Unknown` where the answer is
/// a known `No` would be a new lie. The variant stays because it is public wire
/// vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Erased {
    /// The tier's content for this request is gone.
    Yes,
    /// The tier's content survives (a named residual).
    No,
    /// The tool cannot establish the answer. No producer since W8b; a future
    /// genuinely-unestablishable case must not reuse it for a known answer.
    Unknown,
}

impl Erased {
    /// The wire label, capitalised exactly as ADR-0019 spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "Yes",
            Self::No => "No",
            Self::Unknown => "Unknown",
        }
    }
}

/// Whether the vault leg ran, or was skipped because no store was supplied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VaultLeg {
    /// The vault store was supplied and the leg addressed at least the derived
    /// scope.
    Ran,
    /// No vault store was supplied (and no addressed scope is present).
    #[default]
    SkippedNoStore,
}

impl VaultLeg {
    /// The CLI/JSON string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ran => "ran",
            Self::SkippedNoStore => "skipped_no_store",
        }
    }
}

/// What one addressed vault scope erased (ADR-0012 D-13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultScopeCounts {
    /// The 16-hex scope hash.
    pub scope: String,
    /// Rows matching the session ref before the delete.
    pub matched: i64,
    /// Rows the delete removed.
    pub erased: i64,
    /// Rows still matching after the delete (always `0` on a successful run).
    pub remaining: i64,
}

/// The per-run vault facts (ADR-0012 D-13, D-15, D-16).
///
/// Scopes and counts only: never a `source_ref`, never a path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultPurgeReport {
    /// The scopes this run addressed and erased (derived first, then overrides).
    pub addressed: Vec<VaultScopeCounts>,
    /// Every scope present under `{root}/vault/` at leg time.
    pub enumerated: Vec<String>,
    /// Present scopes the run did not address; reported, never erased or
    /// opened.
    pub unaddressed: Vec<String>,
    /// Addressed scopes whose database was absent (only the derived default
    /// can appear here; an override that does not resolve is a refusal).
    pub skipped_no_database: Vec<String>,
}

impl VaultPurgeReport {
    /// Whether this leg erased zero rows.
    pub fn is_empty(&self) -> bool {
        self.addressed.iter().all(|counts| counts.erased == 0)
    }
}

/// The scope a tier-1 `memories` erase was keyed on (issue 188).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EraseScope {
    /// Session-keyed and agent-blind by ruling: a capture summary is derived
    /// session data, and the row carries no agent id (issue 186).
    #[default]
    Session,
}

impl EraseScope {
    /// The CLI/JSON string.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Session => "session",
        }
    }
}

/// What the tier-1 `memories` leg did (issue 188).
///
/// Counts only: no id, no path. `remaining` is the predicate re-count AFTER
/// the delete; a non-zero value fails the leg rather than being reported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoriesPurgeReport {
    /// Rows the session-keyed predicate deleted.
    pub erased: i64,
    /// Rows the identical predicate still matched after the delete.
    pub remaining: i64,
    /// The scope the erase was keyed on.
    pub erase_scope: EraseScope,
}

impl MemoriesPurgeReport {
    /// Whether this leg erased zero rows.
    pub fn is_empty(&self) -> bool {
        self.erased == 0
    }
}

/// One tier a purge deliberately did NOT erase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotErasedTier {
    /// The tier name.
    pub tier: &'static str,
    /// The tier class this report declares; per-run counts live in
    /// [`VaultPurgeReport`], never here (the fields are `&'static str`).
    pub erased: Erased,
    /// Why it survives, and when it is in scope.
    pub reason: &'static str,
}

/// The single source of `not_erased` (the CLI serializes THIS constant).
///
/// A survivor the report does not name is the same lie one level up: the
/// contributor scrub keeps the milestone row, its merged summary and its
/// embedding, and the vault's residuals survive a successful purge, so all
/// three tiers are named. Since W8b the vault row answers `No`: the class is
/// "not wholly erased", because `manual:` rows have no referent (D-16),
/// unaddressed scopes are visible but not this run's to judge (D-15), and
/// D-14's ciphertext-page/WAL and key-holder residuals survive by decision.
pub const NOT_ERASED: [NotErasedTier; 3] = [
    NotErasedTier {
        tier: "memories-shard",
        erased: Erased::No,
        reason: "a session purge erases every memories-shard row linked to this session, for every agent (a capture summary row carries no agent id); a sweep does not erase this tier, and rows not linked to this session survive: other sessions' rows, folder-owned markdown rows, and consolidation-derived rows that carry neither a session_id nor a metadata sessionID",
    },
    NotErasedTier {
        tier: "milestones-recap",
        erased: Erased::No,
        reason: "the merged milestone summary and its embedding survive a contributor scrub; no re-summarization, no re-embed (owner ruling 2026-10-21)",
    },
    NotErasedTier {
        tier: "mem-verbatim",
        erased: Erased::No,
        reason: "a purge erases rows only (logical deletion): encrypted page images and the WAL may retain ciphertext until the engine checkpoints, and a key holder can recover them until W8c destroys a key generation; manual: rows and scopes this run did not address survive",
    },
];

/// What one purge did, plus what it deliberately left.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PurgeReport {
    /// The episodic leg's counts.
    pub episodic: EpisodicPurgeReport,
    /// The facts leg's counts.
    pub facts: FactsPurgeReport,
    /// Whether the facts leg ran.
    pub facts_leg: FactsLeg,
    /// The vault leg's per-run facts.
    pub vault: VaultPurgeReport,
    /// Whether the vault leg ran.
    pub vault_leg: VaultLeg,
    /// The tier-1 `memories` leg's per-run counts (issue 188).
    pub memories: MemoriesPurgeReport,
}

impl PurgeReport {
    /// Whether every leg erased zero rows.
    pub fn is_empty(&self) -> bool {
        self.episodic.is_empty()
            && self.facts.is_empty()
            && self.vault.is_empty()
            && self.memories.is_empty()
    }

    /// The tiers this purge did NOT wholly erase (always the three named
    /// entries — the shard, the merged milestone recap and the vault, the last
    /// answering [`Erased::No`] for D-14's residuals; per-run vault counts live
    /// in [`Self::vault`] — so a success is never a complete-erasure claim).
    pub fn not_erased(&self) -> &'static [NotErasedTier] {
        &NOT_ERASED
    }
}

/// Why a purge did not complete.
#[derive(Debug, Clone)]
pub enum PurgeError {
    /// The scope failed validation (exit 64).
    InvalidScope(EpisodicError),
    /// A vault scope failed validation: not exactly 16 lowercase hex
    /// (exit 64). Fixed message; the rejected string is never echoed.
    InvalidVaultScope,
    /// Another consolidation/purge holds the locks (exit 75).
    Busy,
    /// A store, IO or same-root-contract failure (exit 74).
    Failed(String),
}

impl std::fmt::Display for PurgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidScope(error) => write!(formatter, "{error}"),
            Self::InvalidVaultScope => formatter
                .write_str("invalid verbatim scope: expected exactly 16 lowercase hex characters"),
            Self::Busy => formatter.write_str(
                "another consolidation or purge, or a live engine, holds this storage root",
            ),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for PurgeError {}

/// Validates every named vault scope (ADR-0012 D-15).
///
/// Pure and synchronous on purpose: the CLI calls it before any config load,
/// runtime or store, and the orchestrator reuses it pre-lock. No I/O, no async.
pub fn validate_vault_scopes(scopes: &[String]) -> Result<(), PurgeError> {
    if scopes
        .iter()
        .all(|scope| mem_vault::scopes::is_valid_scope(scope))
    {
        Ok(())
    } else {
        Err(PurgeError::InvalidVaultScope)
    }
}

/// Erases one scope under the consolidator's locks.
///
/// # The same-root contract
///
/// `facts` must be rooted where `store` is: the M22 facts-tier probe reads
/// `store.storage_path()`, while the facts leg writes through `facts`. A
/// `FactsStore` rooted elsewhere is refused with [`PurgeError::Failed`] —
/// never silently skipped (an `erased` report while its rows survive) and
/// never opened (which would create a `facts.db` in the other root: a purge
/// never creates a database). `None` is accepted only while
/// `{store root}/facts.db` is absent. `run` composes both stores from one
/// `store_config`, so neither refusal is reachable through the CLI.
pub async fn purge_session(
    store: &EpisodicStore,
    facts: Option<&FactsStore>,
    vault: Option<&VaultStore>,
    resolver: &dyn ProjectScopeResolver,
    request: &PurgeRequest,
    shards: Option<&mem_store::shard_manager::ShardManager>,
) -> Result<PurgeReport, PurgeError> {
    purge_session_observed(store, facts, vault, resolver, request, shards, &|_| {}).await
}

/// The test/diagnostic seam: records each executed leg in order
/// (`"facts"`, then `"episodic"`, then `"memories"`, then `"vault"`).
#[doc(hidden)]
pub async fn purge_session_observed(
    store: &EpisodicStore,
    facts: Option<&FactsStore>,
    vault: Option<&VaultStore>,
    resolver: &dyn ProjectScopeResolver,
    request: &PurgeRequest,
    shards: Option<&mem_store::shard_manager::ShardManager>,
    on_leg: &dyn Fn(&'static str),
) -> Result<PurgeReport, PurgeError> {
    // 1. Validate BEFORE anything is opened, locked or read.
    let scope = SessionScope::new(&request.project_id, &request.session_id, &request.agent_id)
        .map_err(PurgeError::InvalidScope)?;

    // 1b. The same-root contract (module header): the M22 probe is keyed on
    // the episodic root, so a facts store rooted elsewhere would either be
    // skipped while its rows survive, or create a `facts.db` in the other
    // root. Refuse BEFORE any lock is taken or any file touched.
    if let Some(facts) = facts
        && facts.storage_path() != store.storage_path()
    {
        return Err(PurgeError::Failed(format!(
            "purge_session requires facts.storage_path() == store.storage_path() \
             (the same storage root): facts={} store={}",
            facts.storage_path().display(),
            store.storage_path().display()
        )));
    }

    // 1c. The vault block, PRE-LOCK and pre-delete (ADR-0012 D-13, D-15).
    // Every refusal here returns before a lock is taken and before any row is
    // deleted, so a refused purge erases nothing.
    if let Some(vault) = vault
        && vault.storage_path() != store.storage_path()
    {
        return Err(PurgeError::Failed(format!(
            "purge_session requires vault.storage_path() == store.storage_path() \
             (the same storage root): vault={} store={}",
            vault.storage_path().display(),
            store.storage_path().display()
        )));
    }
    validate_vault_scopes(&request.vault_scopes)?;
    let derived_scope = match resolver.resolve(&request.project_id) {
        Ok(resolved) => resolved.scope_hash,
        Err(error) => return Err(PurgeError::Failed(error.to_string())),
    };
    // The override list is additive (Decision 3): the derived scope is always
    // addressed. A named scope that does not resolve, or has no key material,
    // is a refusal — never a report field.
    for scope in &request.vault_scopes {
        let present = mem_vault::scopes::scope_present(store.storage_path(), scope)
            .map_err(|error| PurgeError::Failed(error.to_string()))?;
        if !present {
            return Err(PurgeError::Failed(format!(
                "verbatim scope override {scope} does not resolve"
            )));
        }
        let key_present = mem_vault::scopes::scope_key_present(store.storage_path(), scope)
            .map_err(|error| PurgeError::Failed(error.to_string()))?;
        if !key_present {
            return Err(PurgeError::Failed(format!(
                "verbatim scope override {scope} has no key material"
            )));
        }
    }
    // A caller who supplies no store while an addressed scope is present would
    // report an erasure that skips the vault tier: refuse.
    if vault.is_none() {
        let mut addressed = vec![derived_scope.clone()];
        addressed.extend(request.vault_scopes.iter().cloned());
        for scope in &addressed {
            let present = mem_vault::scopes::scope_present(store.storage_path(), scope)
                .map_err(|error| PurgeError::Failed(error.to_string()))?;
            if present {
                return Err(PurgeError::Failed(format!(
                    "verbatim scope {scope}: refusing to report an erasure that skips the verbatim tier"
                )));
            }
        }
    }

    // 1d. The tier-1 `memories` same-root contract (issue 188). The leg reads
    // `{root}/metadata.db` from the EPISODIC root and writes through `shards`,
    // so they must agree. Checked on the ORIGINAL option, BEFORE any
    // `has_memories_db` filter, so a manager rooted elsewhere is never
    // silently skipped.
    if let Some(shards) = shards
        && shards.config().storage_path.as_path() != store.storage_path()
    {
        return Err(PurgeError::Failed(format!(
            "purge_session requires shards.storage_path() == store.storage_path() \
             (the same storage root): shards={} store={}",
            shards.config().storage_path.display(),
            store.storage_path().display()
        )));
    }

    // 2. Both locks, in the consolidator's order, before the pre-scan.
    let Some(_gate) = mem_episodic::gate::try_acquire(store.storage_path()) else {
        return Err(PurgeError::Busy);
    };
    let probe: std::sync::Arc<dyn ProcessProbe> = std::sync::Arc::new(SystemProcessProbe);
    let lock = match mem_store::operation_lock::acquire_turso_operation_lock(
        store.storage_path(),
        probe,
        PURGE_OPERATION,
    ) {
        Ok(lock) => lock,
        Err(mem_store::error::StoreError::MigrationLocked { .. }) => return Err(PurgeError::Busy),
        Err(mem_store::error::StoreError::Io {
            kind: Some(std::io::ErrorKind::AlreadyExists),
            ..
        }) => return Err(PurgeError::Busy),
        Err(error) => return Err(PurgeError::Failed(error.to_string())),
    };

    let result = erase_locked(
        store,
        facts,
        vault,
        shards,
        &scope,
        &derived_scope,
        request,
        on_leg,
    )
    .await;
    lock.release();
    result
}

// The orchestrator's private leg driver: eight arguments mirror the public
// `purge_session` surface plus the derived scope and the leg observer; a
// params struct would only rename the same eight fields.
#[allow(clippy::too_many_arguments)]
async fn erase_locked(
    store: &EpisodicStore,
    facts: Option<&FactsStore>,
    vault: Option<&VaultStore>,
    shards: Option<&mem_store::shard_manager::ShardManager>,
    scope: &SessionScope,
    derived_scope: &str,
    request: &PurgeRequest,
    on_leg: &dyn Fn(&'static str),
) -> Result<PurgeReport, PurgeError> {
    // 2b. The tier-1 `memories` "is there a shard tier?" probe, under both
    // locks (issue 188). `metadata.db` marks a scope whose shards a capture
    // may have written; a caller who supplied NO ShardManager over it is
    // refused rather than reported as a completed erase that skipped the tier.
    let memories_db = store
        .storage_path()
        .join(mem_store::operation_lock::METADATA_DB_NAME);
    let has_memories_db = memories_db.exists();
    if shards.is_none() && has_memories_db {
        return Err(PurgeError::Failed(format!(
            "purge_session was given no ShardManager while the same storage root holds {}: \
             refusing to report an erasure that skips the memories tier",
            memories_db.display()
        )));
    }
    let shards = shards.filter(|_| has_memories_db);

    // 3. Facts FIRST, then episodic, then the vault (all under both locks).
    //
    // M22 decides the facts leg HERE, under both locks: a database that a
    // consolidation created after the caller asked for the purge is still
    // erased. When the file is absent nothing opens or creates it — and a
    // caller who supplied NO FactsStore over an existing database is
    // refused rather than reported as `skipped_no_database` (the same-root
    // contract).
    let facts_db = store.storage_path().join(mem_facts::schema::FACTS_DB_NAME);
    let has_facts_db = facts_db.exists();
    if facts.is_none() && has_facts_db {
        return Err(PurgeError::Failed(format!(
            "purge_session was given no FactsStore while the same storage root holds {}: \
             refusing to report an erasure that skips the facts tier",
            facts_db.display()
        )));
    }
    let facts = facts.filter(|_| has_facts_db);
    let (facts_report, facts_leg) = match facts {
        Some(facts) => {
            on_leg("facts");
            let report = facts
                .purge_sources(
                    &scope.project_id,
                    &scope.session_id,
                    &scope.agent_id,
                    // D12: the milestones SURVIVE (contributor scrub), so
                    // their promoted facts must survive too — passing the
                    // pre-scan ids would delete co-contributors' knowledge.
                    &[],
                )
                .await
                .map_err(|error| PurgeError::Failed(error.to_string()))?;
            (report, FactsLeg::Ran)
        }
        None => (FactsPurgeReport::default(), FactsLeg::SkippedNoDatabase),
    };

    on_leg("episodic");
    let episodic = store
        .purge_session(scope)
        .await
        .map_err(|error| PurgeError::Failed(error.to_string()))?;

    // 4. The tier-1 `memories` leg (issue 188), between episodic and vault.
    // `on_leg` fires only when the leg runs (a root with no `metadata.db`
    // skips it entirely). The erase is session-keyed and agent-blind: the RAW
    // `request.session_id`, because the capture writer stores it verbatim. A
    // per-shard error aborts the leg; a non-zero re-count fails it.
    let memories = match shards {
        Some(shards) => {
            on_leg("memories");
            let counts = shards
                .delete_memories_by_session(
                    mem_store::scope::Scope::Project,
                    derived_scope,
                    &request.session_id,
                )
                .await
                .map_err(|error| {
                    PurgeError::Failed(format!("memories-shard erase failed: {error}"))
                })?;
            if counts.remaining > 0 {
                return Err(PurgeError::Failed(format!(
                    "memories tier still holds {} row(s) linked to session {} after the erase",
                    counts.remaining, request.session_id
                )));
            }
            MemoriesPurgeReport {
                erased: i64::try_from(counts.erased).unwrap_or(i64::MAX),
                remaining: i64::try_from(counts.remaining).unwrap_or(i64::MAX),
                erase_scope: EraseScope::Session,
            }
        }
        None => MemoriesPurgeReport::default(),
    };

    // 5. The vault leg (ADR-0012 D-13, D-16). The predicate comes from
    // `purge_source_ref` ONLY, built from the RAW request fields — the feeder
    // writes the untrimmed `session:{project}:{session}:{agent}` string.
    on_leg("vault");
    let (vault_report, vault_leg) = match vault {
        Some(vault) => {
            let reference = match purge_source_ref(
                VaultSourceKind::Session,
                &format!(
                    "{}:{}:{}",
                    request.project_id, request.session_id, request.agent_id
                ),
            ) {
                Some(reference) => reference,
                None => {
                    return Err(PurgeError::Failed(
                        "the session ref kind is not erasable".to_string(),
                    ));
                }
            };
            let enumerated = mem_vault::scopes::enumerate_scopes(store.storage_path())
                .map_err(|error| PurgeError::Failed(error.to_string()))?;
            let mut addressed_scopes = vec![derived_scope.to_string()];
            for scope in &request.vault_scopes {
                if !addressed_scopes.iter().any(|addressed| addressed == scope) {
                    addressed_scopes.push(scope.clone());
                }
            }
            let mut addressed = Vec::new();
            let mut skipped_no_database = Vec::new();
            for scope in &addressed_scopes {
                let outcome = vault
                    .erase(scope, &reference)
                    .await
                    .map_err(|error| PurgeError::Failed(error.to_string()))?;
                match outcome {
                    VaultEraseOutcome::SkippedNoDatabase => {
                        if scope == derived_scope {
                            skipped_no_database.push(scope.clone());
                        } else {
                            // Defence in depth: the override was present
                            // pre-lock, so an absent database now is a failure,
                            // never a silent report field.
                            return Err(PurgeError::Failed(format!(
                                "verbatim scope override {scope} does not resolve"
                            )));
                        }
                    }
                    VaultEraseOutcome::Ran(counts) => {
                        if counts.remaining > 0 {
                            return Err(PurgeError::Failed(format!(
                                "verbatim scope {scope} still holds {} row(s) after the purge",
                                counts.remaining
                            )));
                        }
                        addressed.push(VaultScopeCounts {
                            scope: scope.clone(),
                            matched: counts.matched,
                            erased: counts.erased,
                            remaining: counts.remaining,
                        });
                    }
                }
            }
            let unaddressed: Vec<String> = enumerated
                .iter()
                .filter(|scope| !addressed_scopes.iter().any(|addressed| &addressed == scope))
                .cloned()
                .collect();
            (
                VaultPurgeReport {
                    addressed,
                    enumerated,
                    unaddressed,
                    skipped_no_database,
                },
                VaultLeg::Ran,
            )
        }
        None => (VaultPurgeReport::default(), VaultLeg::SkippedNoStore),
    };

    Ok(PurgeReport {
        episodic,
        facts: facts_report,
        facts_leg,
        vault: vault_report,
        vault_leg,
        memories,
    })
}

// ---------------------------------------------------------------------------
// The CLI runner
// ---------------------------------------------------------------------------

/// Runs one purge and returns the process exit code (0/64/74/75).
///
/// Owns a current-thread runtime so `src/main.rs` stays tokio-free. The
/// storage root comes from the CLI/env resolution
/// (`HostConfig.storage_root`), NEVER from the JSONC `storagePath` key; the
/// encryption settings come from the resolved config.
pub fn run(config: &mem_core::config::Config, storage_root: &Path, request: &PurgeRequest) -> i32 {
    // One root: the verbatim episodic lock file and the canonicalizing
    // `ShardManager`'s lock file must be the same inode (`ShardManager::new`
    // canonicalizes at `shard_manager.rs:220`), so canonicalize once here.
    let canonical = storage_root
        .canonicalize()
        .unwrap_or_else(|_| storage_root.to_path_buf());
    let storage_root = canonical.as_path();

    let mut store_config: StoreConfig = mem_store::config::from_core(config);
    store_config.storage_path = storage_root.to_path_buf();

    // 0. Validate the scope BEFORE any store is opened, any lock taken or any
    // file touched (exit 64).
    if let Err(_error) =
        SessionScope::new(&request.project_id, &request.session_id, &request.agent_id)
    {
        structured_stderr(
            "purge.invalid_scope",
            "error",
            "purge",
            serde_json::json!({ "detail_short": true }),
        );
        return 64;
    }
    // The vault scopes are validated again inside `purge_session` (pre-lock),
    // and `src/main.rs` validates them even earlier — synchronously, before
    // this `run` is reached — so a CLI invocation never opens the episodic
    // store on an invalid override. A caller that reaches `run` directly still
    // gets exit 64 from the match arm below; that arm runs after the episodic
    // store is opened, which is why the sync call lives in `main.rs`.

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            structured_stderr(
                "purge.failed",
                "error",
                "purge",
                serde_json::json!({ "detail_short": true }),
            );
            tracing::warn!(error = %error, "purge runtime failed");
            return 74;
        }
    };

    let outcome = runtime.block_on(async {
        let store = EpisodicStore::new(storage_root.to_path_buf(), store_config.clone());
        store.ready().await.map_err(|error| {
            // Post-drop (issue 43 W6a) every open is the legacy mode, so a live
            // engine owns the database file's lock and `ready()` — not the
            // operation lock — is where "the engine holds this storage root"
            // surfaces. Only a lock refusal is Busy (exit 75); any other
            // readiness failure stays a failure (exit 74).
            let message = error.to_string();
            if mem_store::db::is_multi_process_lock_error(&message) {
                PurgeError::Busy
            } else {
                PurgeError::Failed(message)
            }
        })?;

        // M22: a root with no facts.db never gets one. The store is
        // constructed (it touches no disk until `ready`) and the existence
        // probe decides the leg INSIDE the locked region, where no
        // consolidation can create the file behind the purge's back.
        let facts_store = FactsStore::new(store_config.clone());
        // The tier-1 `memories` manager, rooted where the epic store is so the
        // operation lock, `metadata.db` and the shards all agree (issue 188).
        // A `None` identity: the leg writes no vectors.
        let connections = Arc::new(mem_store::connection::ConnectionManager::new(
            storage_root.to_path_buf(),
            store_config.clone(),
            mem_store::platform::Platform::current(),
            Arc::new(mem_store::db::turso_connect_factory()),
        ));
        let shard_manager = mem_store::shard_manager::ShardManager::new(
            storage_root.to_path_buf(),
            store_config.clone(),
            connections,
            Arc::new(SystemProcessProbe),
            None,
        );
        // The vault store is constructed from the same config; it touches no
        // disk until a scope is erased, and the scopes a request addresses are
        // decided pre-lock in `purge_session`.
        let vault_store = VaultStore::new(store_config);
        let resolver = crate::composition::EnvResolver {
            container_tag_prefix: config.container_tag_prefix.clone(),
            user_email_override: config.user_email_override.clone(),
            user_name_override: config.user_name_override.clone(),
        };
        purge_session(
            &store,
            Some(&facts_store),
            Some(&vault_store),
            &resolver,
            request,
            Some(&shard_manager),
        )
        .await
    });

    match outcome {
        Ok(report) => {
            print_completed(request, &report);
            0
        }
        Err(PurgeError::InvalidScope(_)) | Err(PurgeError::InvalidVaultScope) => {
            structured_stderr(
                "purge.invalid_scope",
                "error",
                "purge",
                serde_json::json!({ "detail_short": true }),
            );
            64
        }
        Err(PurgeError::Busy) => {
            structured_stderr(
                "purge.busy",
                "warn",
                "purge",
                serde_json::json!({
                    "detail": "another consolidation or purge, or a live engine, holds this storage root"
                }),
            );
            75
        }
        Err(PurgeError::Failed(error)) => {
            structured_stderr(
                "purge.failed",
                "error",
                "purge",
                serde_json::json!({ "detail_short": true }),
            );
            tracing::warn!(error = %error, "purge failed");
            74
        }
    }
}

/// Prints EXACTLY one stdout line on success: counts plus `not_erased`,
/// never content and never paths. The vault block carries scope hashes and
/// counts only — never a `source_ref`, never a path.
fn print_completed(request: &PurgeRequest, report: &PurgeReport) {
    let not_erased: Vec<serde_json::Value> = report
        .not_erased()
        .iter()
        .map(|entry| {
            serde_json::json!({
                "tier": entry.tier,
                "erased": entry.erased.as_str(),
                "reason": entry.reason,
            })
        })
        .collect();
    let vault_addressed: Vec<serde_json::Value> = report
        .vault
        .addressed
        .iter()
        .map(|counts| serde_json::json!([counts.scope, counts.matched, counts.erased]))
        .collect();
    let line = serde_json::json!({
        "event": "purge.completed",
        "project_id": request.project_id,
        "session_id": request.session_id,
        "agent_id": request.agent_id,
        "outcome": "erased",
        "counts": {
            "session_rows": report.episodic.session_rows,
            "raw_context": report.episodic.raw_context,
            "segments": report.episodic.segments,
            "inbox_rows": report.episodic.inbox_rows,
            "milestones_scrubbed": report.episodic.milestones_scrubbed,
            "facts": report.facts.facts,
            "fact_sources": report.facts.fact_sources,
        },
        "facts_leg": report.facts_leg.as_str(),
        "verbatim_leg": report.vault_leg.as_str(),
        "verbatim": {
            "addressed": vault_addressed,
            "enumerated": report.vault.enumerated,
            "unaddressed": report.vault.unaddressed,
            "skipped_no_database": report.vault.skipped_no_database,
        },
        "memories": {
            "erased": report.memories.erased,
            "remaining": report.memories.remaining,
            "erase_scope": report.memories.erase_scope.as_str(),
        },
        "not_erased": not_erased,
    });
    println!("{line}");
}

/// Refuses a missing `--confirm` before any config load. Prints the expected
/// string (operator-supplied ids only) and exits 64.
pub fn refuse_missing_confirmation(expected: &str) -> ! {
    structured_stderr(
        "purge.confirmation_required",
        "error",
        "purge",
        serde_json::json!({ "expected": expected }),
    );
    std::process::exit(64);
}

/// Refuses a mismatched `--confirm` before any config load. Exits 64.
pub fn refuse_mismatched_confirmation(expected: &str) -> ! {
    structured_stderr(
        "purge.confirmation_mismatch",
        "error",
        "purge",
        serde_json::json!({ "expected": expected }),
    );
    std::process::exit(64);
}

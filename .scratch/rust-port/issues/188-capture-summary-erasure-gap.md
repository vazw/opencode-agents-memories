# 188 — A capture summary survives the purge of the session it derives from

Status: ready-for-agent — 2026-12-10 — fully specified and ready for an AFK agent; the work opens with measurement. Close the gap by erasing capture summaries on `purge_session` through a new `Arc<ShardManager>` parameter on `crates/mem-bridge/src/purge.rs` (5→6 args, plus 6→7 on `purge_session_observed`), carrying a `MemoriesPurgeReport`-style per-run count into `purge.completed`, and updating the 33 call sites in four files.
Filed: 2026-12-10 by the capture-ownership ruling wave (blueprint `20261210-0751-capture-ownership-ruling-r4`), spawned from issue 186's ruling that a tier-1 capture summary is derived session data.

## The gap

A capture writes a summary row into the tier-1 `memories` shard. Its id is deterministic — `capture_summary_row_id` (`crates/mem-bridge/src/capture.rs:67-72`) is `sha256("capture-summary-v1" \u{1} container_tag \u{1} capture_id)`, prefixed `auto-capture-` — and the row carries its session in two places: in metadata (`sessionID`, serialized by `fn capture_summary_metadata`, `crates/mem-bridge/src/capture.rs:378-399`) and, post-v2, in a real `session_id` column that every capture insert fills (`crates/mem-bridge/src/capture.rs:324` `session_id: Some(input.session_id.clone())`; the column arrives via `MEMORY_SHARD_V2_ALTER`, `crates/mem-store/src/sql.rs:100-105`).

`purge_session` (`crates/mem-episodic/src/purge.rs:252`; bridge entry `crates/mem-bridge/src/purge.rs:336`) never touches tier-1: it erases the episodic leg, the facts leg and the vault leg, and the `memories` shard is reported `not_erased`. So after a purge the capture row stays retrievable through `GET_MEMORIES_BY_SESSION_ID` (`crates/mem-store/src/sql.rs:451-456`), still matches its purged session, and remains injectable.

## Why it is a promise gap now

Issue 186's ruling makes the row derived session data, not a user-owned memory with its own lifecycle. A purge that leaves a row derived from the purged session therefore breaks the expectation the purge sets. The residue is already disclosed — `purge.completed` is never readable as a complete erasure (`crates/mem-bridge/src/purge.rs:54-58`) and the tier-1 entry is named `not_erased` in `NOT_ERASED` (`crates/mem-bridge/src/purge.rs:231-236`). What is missing is a priced path, not honesty.

## What closing it costs

1. A walk over every shard in the scope with the predicate `session_id = ? OR (session_id IS NULL AND metadata LIKE ?)` (`crates/mem-store/src/sql.rs:451-456`). No delete-by-session constant exists — `crates/mem-store/src/sql.rs:597` is `DELETE_MEMORY_BY_ID` by id only — so the constant is new and departs from the upstream-golden tier-1 SQL set (`crates/mem-store/tests/golden_sql.rs`). The measurement opens by pricing this walk.
2. **The wiring.** `purge_session` (`crates/mem-bridge/src/purge.rs:336-343`) holds no memories-shard handle, and `run` (`crates/mem-bridge/src/purge.rs:607`, whose stores are built at `:649` `EpisodicStore::new`, `:668` `FactsStore::new`, `:672` `VaultStore::new`) builds none. Construct `SystemProcessProbe` / `ConnectionManager::new` / `ShardManager::new` inside `run` as `crates/mem-bridge/src/composition.rs:193,215,236` do, add the handle as a parameter to `purge_session` (5→6 args) and to `purge_session_observed` (`crates/mem-bridge/src/purge.rs:349`, 6→7 args), and update **33 call sites in four files**:
   - `purge_session`: `crates/mem-bridge/tests/purge_cli.rs:273,371,386,418,445,454,470,489,502,560,894,995` (12), `crates/mem-bridge/tests/purge_vault.rs:95,124,129,148,174,197,228,257,277,311,341,366` (12), `crates/mem-bridge/tests/promotion_end_to_end.rs:831,922,1006,1038` (4), and `run`'s own call at `crates/mem-bridge/src/purge.rs:678` (1);
   - `purge_session_observed`: `crates/mem-bridge/tests/purge_cli.rs:193,952`, `crates/mem-bridge/tests/purge_vault.rs:391`, and the delegating call inside `purge_session` at `crates/mem-bridge/src/purge.rs:343` (4).
3. A **new** `MemoriesPurgeReport` per-run struct — absent at HEAD (`grep -rn 'MemoriesPurgeReport' crates/ src/` exits `1`), so this is new work — added as a `pub memories: MemoriesPurgeReport` field on `PurgeReport` (`crates/mem-bridge/src/purge.rs:251-262`, whose `#[derive(…, Default)]` at `:250` the new field needs no change to), carrying `erased: i64`, `remaining: i64` and `erase_scope: EraseScope { Session }`, and emitted as a top-level `"memories": { erased, remaining, erase_scope: "session" }` object inside the `purge.completed` `json!` block (`crates/mem-bridge/src/purge.rs:747-772`), mirroring the `VaultPurgeReport` precedent (`crates/mem-bridge/src/purge.rs:190-208`). This is where the count and the agent-blind scope live, because `NotErasedTier.reason` is `&'static str` (`crates/mem-bridge/src/purge.rs:212-220`) and structurally cannot carry a per-run number.
4. **The reason string is false at HEAD.** `"no per-session provenance; Phase 4"` (`crates/mem-bridge/src/purge.rs:235`) is false for capture rows — not a design limitation to be reworded cosmetically — because `session_id` exists (`crates/mem-store/src/sql.rs:100-105`) and every capture insert fills it (`crates/mem-bridge/src/capture.rs:324`). Nothing may claim the erase is impossible. Because `NotErasedTier` is `{ tier: &'static str, erased: Erased, reason: &'static str }` (`crates/mem-bridge/src/purge.rs:212-220`) and holds no count, the reword must state only the static facts — that the purge removed this session's summaries across **every agent**, and what genuinely survives (pre-v2 rows, if the measurement finds any) — while the per-run numbers live in `MemoriesPurgeReport` (bullet 3).

**The agent/session semantics (ruled).** A capture row stores no agent: `capture_summary_metadata` (`crates/mem-bridge/src/capture.rs:378-399`) serializes exactly `source`, `sessionID`, `captureTimestamp`, `promptId`, and the writer holds `entry.agent_id` (`crates/mem-bridge/src/capture.rs:1858-1875`) but drops it. The purge key, however, is the project/session/agent triple (`PurgeRequest`, `crates/mem-bridge/src/purge.rs:84-90`, agent required; `SessionScope`, `crates/mem-episodic/src/purge.rs:58-64`). A bare `session_id = ?` therefore erases the same-session/other-agent summaries too. Ruled: **derived session data is session-scoped** — accepted, because a capture summary derives from the session, not the agent, and disclosed through two concrete carriers: the `MemoriesPurgeReport` per-run struct (`erased`, `remaining`, `erase_scope: Session`, serialized into `purge.completed`) and the static `memories-shard` reason string above — never through prose in this issue alone. The rejected alternative is `agentID` provenance in metadata or a column first: a shard-schema and write-path change, and an agent-scoped purge is not honest until that provenance lands.

## Open measurement questions

- (i) The predicate cost across the shards of one scope, measured.
- (ii) The ordering against `with_scope_write_lock(Scope::Project, …)` at `crates/mem-bridge/src/capture.rs:191`, which the chosen `Arc<ShardManager>` seam makes reachable.
- (iii) Does a live root hold rows with `session_id IS NULL` that still carry metadata `sessionID` — the pre-v2 case, given the backfill at `crates/mem-store/src/schema_migrations.rs:313` / `crates/mem-store/src/sql.rs:107-113` and `resolve_session_id` filling the column on every current insert (`crates/mem-store/src/vector.rs:120-121`)?
- (iv) Can one live session hold summaries from more than one agent, which decides whether the session-scoped erase is observable in practice?
- (v) Non-blocking: whether any dedupe path can produce duplicate capture rows — a note only, outside the erase predicate's correctness.

## Acceptance criteria

- [ ] `cargo test -p mem-bridge --test purge_cli -- --exact memories_report_names_erase_scope_and_count` passes (`test result: ok. 1 passed`): the test reads the emitted `purge.completed` JSON on a fixture of two agent summaries in one purged session plus one summary in another session, asserting `memories.erased == 2`, `memories.erase_scope == "session"`, and `memories.erased == 0` after a second call.
- [ ] `cargo test -p mem-bridge --test purge_cli -- --exact memories_other_session_summary_survives` passes: the summary in the other session survives the purge.
- [ ] `cargo test -p mem-bridge --test purge_cli -- --exact memories_folder_owned_rows_survive` passes: rows carrying `metadata.markdownRelPath` survive.
- [ ] A test named `not_erased_memories_reason_names_session_scope` asserts the `memories-shard` reason contains neither `per-session provenance` nor `Phase 4` — so the cosmetic reword that keeps the false clause and appends the scope reds — and that it names the session-wide scope by matching both `session` and `agent`; run with `cargo test -p mem-bridge --test purge_cli -- --exact not_erased_memories_reason_names_session_scope`.
- [ ] `cargo test -p mem-bridge --no-run` exits `0` after the wiring change, so every one of the 33 call sites compiles.

## Not claimed

This gap is not impossible to close. The shipped reason string at `crates/mem-bridge/src/purge.rs:235` is not evidence of impossibility — it is a dedupe-era claim that the measurement above must replace.

## Measured (2026-12-10)

Record: `docs/evidence/capture-summary-erase-20261210/MEASUREMENT.md` (blueprint `20261210-1904-measure-188-erase-r5`).

- (i) predicate cost: band 1 at the census shape (1–8 shards, ≤2,000 rows: 5.771–45.785 ms release) and band 2 / band 3 at the configured cap — `measured 193.518 ms at 50,000 rows` (one shard, release, arm E) and `measured 772.027 ms at 200,000 rows` (four rotations at the cap, release, arm F). The plan is `MULTI-INDEX OR` over `idx_session_id`, not a scan; COUNT and DELETE share it.
- (ii) lock ordering: serialise, not deadlock — both lock files are non-blocking `create_new`, the scope mutex is in-process, and `assert_no_turso_migration_in_progress` has no own-pid exemption. The erase leg must resolve with `get_write_shard_allowing_own_lock` and take any scope write lock after the operation lock; the strict resolver refuses our own pid (measured).
- (iii) pre-v2 rows: reachable only before migrate-on-touch, and migrate-on-touch erases them (v1 shard → `no such column: session_id`; after `ensure_shard_schema`, backfilled and matched). The `OR` fallback is nevertheless load-bearing: `encryption_migrator` rewrites every row without `session_id` (READ).
- (iv) one session, many agents: not observable — two capture ids in one session give two rows with identical metadata keys and no agent discriminator.
- (v) dedupe duplicates: no duplicate possible — the deterministic id is looked up across every shard; same scope + session replays, otherwise a structured collision failure.
- AC 3 (`markdownRelPath` survivors): no explicit exclusion needed — folder rows are written `session_id: None` with exactly `{markdownRelPath, markdownContentHash, source}`; the exact `%"sessionID":"…"%` pattern does not match a path containing the session id (a naive substring LIKE would).

Priced-step corrections:
- Bullet 1 omits migrate-on-touch: the erase leg MUST call `ensure_shard_schema` per shard before the predicate.
- Bullet 4's reason must NOT claim pre-v2 survival, but it MUST name encryption-migrated rows: `encryption_migrator` drops `session_id`, so the `OR` fallback is required.
- Follow-up (band 3, blocks nothing in the wiring wave): a chunked delete or a partial index on `session_id` for scopes at four rotations at the cap (772.027 ms at 200,000 rows).

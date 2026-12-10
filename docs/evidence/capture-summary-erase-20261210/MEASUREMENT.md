# Capture-summary erase: measurement for issue 188

Status: **measurement only** — blueprint `20261210-1904-measure-188-erase-r5`. No production
change, no repository test-suite addition, no ADR edit. This page records numbers and verdicts;
the probes beside it are the gates.

## Method

- Worktree: `/home/opencode/Code/Personal/Rust/opencode-agents-memory/.tmp/scratch/w188-20261210-1904`,
  detached at `52d74a86697bf3c903e8f32a184365358ab98e60`.
- `CARGO_TARGET_DIR=/home/opencode/Code/Personal/Rust/opencode-agents-memory/.tmp/scratch/target-188`
  (isolated; the main tree's target dir was never used by a probe).
- Host: Linux 6.18.67_1, AMD Ryzen 7 2700X (16 threads), 16 GiB free at start, `rustc 1.99.1`.
- Date: 2026-12-10 (UTC).
- Raw stdout: `/home/opencode/Code/Personal/Rust/opencode-agents-memory/.tmp/scratch/188-raw/`
  (gitignored; hashed below). Tracked probes: `measure188_predicate.rs`, `measure188_erase.rs`
  in this directory.
- Both probes are `mod common;` files copied into `crates/mem-store/tests/` and
  `crates/mem-bridge/tests/` in that worktree to compile against the crates' own test seams.
  They are never committed as crate tests.

## Constants and re-derivation

- `embedding_dimensions = 768` — `crates/mem-core/src/config/schema.rs:738`.
- `max_vectors_per_shard = 50_000` — `crates/mem-core/src/config/schema.rs:755`.
- The priced predicate is the exact `GET_MEMORIES_BY_SESSION_ID` text
  (`crates/mem-store/src/sql.rs:451-456`) with the parameter
  `%"sessionID":"<session_id>"%` exactly as `crates/mem-store/src/vector.rs:842-850` builds it.
  No production constant was added; the probe carries the planned DELETE constant's text
  (`DELETE FROM memories WHERE session_id = ? OR (session_id IS NULL AND metadata LIKE ?)`),
  because no `DELETE_…_BY_SESSION` exists at HEAD. Every row is filler: one reused vector,
  **`tags_vector: None`**. A real row with a tags vector is larger; the disk figures below are
  the single-vector case.
- The 1,000-row / `embedding_dimensions: 2` fixture in `crates/mem-store/src/db.rs:851` and
  `connection.rs:489` is a test manager, not the cap, and was not used to pick scale.

Reproduce BOTH profiles — bands are keyed to `release`, so a debug-only re-run reproduces no
banded figure:

```sh
cd /home/opencode/Code/Personal/Rust/opencode-agents-memory
ROOT=$(pwd); export RAW=$ROOT/.tmp/scratch/188-raw CARGO_TARGET_DIR=$ROOT/.tmp/scratch/target-188
export WT=$ROOT/.tmp/scratch/w188-repro
mkdir -p "$RAW"
git worktree add --detach "$WT" 52d74a8
cp docs/evidence/capture-summary-erase-20261210/measure188_predicate.rs "$WT/crates/mem-store/tests/"
cp docs/evidence/capture-summary-erase-20261210/measure188_erase.rs "$WT/crates/mem-bridge/tests/"
cd "$WT"
bash -o pipefail -c 'cargo test --offline -p mem-store --test measure188_predicate -- --nocapture | tee "$RAW/predicate-debug.txt"'
bash -o pipefail -c 'cargo test --offline --release -p mem-store --test measure188_predicate -- --nocapture | tee "$RAW/predicate-release.txt"'
bash -o pipefail -c 'cargo test --offline -p mem-bridge --test measure188_erase -- --nocapture | tee "$RAW/erase-debug.txt"'
```

## (i) Predicate cost at the configured cap

**Command**

```sh
cd "$WT"
bash -o pipefail -c 'cargo test --offline -p mem-store --test measure188_predicate -- --nocapture | tee "$RAW/predicate-debug.txt"'; echo "debug_exit=$?"
bash -o pipefail -c 'cargo test --offline --release -p mem-store --test measure188_predicate -- --nocapture | tee "$RAW/predicate-release.txt"'; echo "release_exit=$?"
```

Compiled first with `cargo test --offline -p mem-store --test measure188_predicate --no-run`;
`check_exit=0`. The mem-bridge probe compiled separately; `check_exit=0`.

**Output — release (the banded profile)**

```text
arm=A profile=release shards=1 rows=1000 n=5 select_count_p50_ms=0.390 select_star_p50_ms=0.397 delete_cold_ms=5.659 delete_shard_p50_ms=5.771 delete_p50_ms=5.771 delete_max_ms=6.189 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=B profile=release shards=4 rows=1000 n=5 select_count_p50_ms=1.605 select_star_p50_ms=1.673 delete_cold_ms=5.413 delete_shard_p50_ms=5.480 delete_p50_ms=22.428 delete_max_ms=23.260 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=C profile=release shards=8 rows=1000 n=5 select_count_p50_ms=3.328 select_star_p50_ms=3.431 delete_cold_ms=7.887 delete_shard_p50_ms=5.616 delete_p50_ms=45.785 delete_max_ms=51.887 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=D profile=release shards=1 rows=2000 n=5 select_count_p50_ms=0.903 select_star_p50_ms=0.904 delete_cold_ms=10.001 delete_shard_p50_ms=10.316 delete_p50_ms=10.316 delete_max_ms=11.339 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=E profile=release shards=1 rows=50000 n=3 select_count_p50_ms=108.016 select_star_p50_ms=NOT-MEASURED delete_cold_ms=192.855 delete_shard_p50_ms=193.518 delete_p50_ms=193.518 delete_max_ms=193.928 remaining=0 band=2 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=F profile=release shards=4 rows=50000 n=3 select_count_p50_ms=429.296 select_star_p50_ms=NOT-MEASURED delete_cold_ms=193.555 delete_shard_p50_ms=193.175 delete_p50_ms=772.027 delete_max_ms=781.659 remaining=0 band=3 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
release_exit=0
```

**Output — debug (not banded)**

```text
arm=A profile=debug shards=1 rows=1000 n=5 select_count_p50_ms=8.839 select_star_p50_ms=9.180 delete_cold_ms=38.789 delete_shard_p50_ms=38.803 delete_p50_ms=38.803 delete_max_ms=39.002 remaining=0 band=n/a plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=B profile=debug shards=4 rows=1000 n=5 select_count_p50_ms=35.668 select_star_p50_ms=36.959 delete_cold_ms=39.142 delete_shard_p50_ms=39.218 delete_p50_ms=156.574 delete_max_ms=158.202 remaining=0 band=n/a plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=C profile=debug shards=8 rows=1000 n=5 select_count_p50_ms=71.192 select_star_p50_ms=73.931 delete_cold_ms=38.918 delete_shard_p50_ms=39.392 delete_p50_ms=314.662 delete_max_ms=322.692 remaining=0 band=n/a plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=D profile=debug shards=1 rows=2000 n=5 select_count_p50_ms=18.330 select_star_p50_ms=18.457 delete_cold_ms=70.995 delete_shard_p50_ms=71.167 delete_p50_ms=71.167 delete_max_ms=76.361 remaining=0 band=n/a plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=E profile=debug shards=1 rows=50000 n=3 select_count_p50_ms=1658.230 select_star_p50_ms=NOT-MEASURED delete_cold_ms=1720.904 delete_shard_p50_ms=1704.391 delete_p50_ms=1704.391 delete_max_ms=1720.904 remaining=0 band=n/a plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=F profile=debug shards=4 rows=50000 n=3 select_count_p50_ms=6487.458 select_star_p50_ms=NOT-MEASURED delete_cold_ms=1733.269 delete_shard_p50_ms=1728.113 delete_p50_ms=6904.341 delete_max_ms=7057.710 remaining=0 band=n/a plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
debug_exit=0
```

**Results**

| Arm | Shards × rows | Profile | N | p50 (ms) | max (ms) | Band | Label |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A | 1 × 1,000 | release | 5 | 5.771 | 6.189 | 1 | MEASURED on the synthetic shard; production inference MODELLED |
| B | 4 × 1,000 | release | 5 | 22.428 | 23.260 | 1 | MEASURED on the synthetic shard; production inference MODELLED |
| C | 8 × 1,000 | release | 5 | 45.785 | 51.887 | 1 | MEASURED on the synthetic shard; production inference MODELLED |
| D | 1 × 2,000 | release | 5 | 10.316 | 11.339 | 1 | MEASURED on the synthetic shard; production inference MODELLED |
| E | 1 × 50,000 | release | 3 | 193.518 | 193.928 | 2 | MEASURED on the synthetic shard; production inference MODELLED |
| F | 4 × 50,000 | release | 3 | 772.027 | 781.659 | 3 | MEASURED on the synthetic shard; production inference MODELLED |
| A | 1 × 1,000 | debug | 5 | 38.803 | 39.002 | n/a | MEASURED on the synthetic shard; production inference MODELLED |
| B | 4 × 1,000 | debug | 5 | 156.574 | 158.202 | n/a | MEASURED on the synthetic shard; production inference MODELLED |
| C | 8 × 1,000 | debug | 5 | 314.662 | 322.692 | n/a | MEASURED on the synthetic shard; production inference MODELLED |
| D | 1 × 2,000 | debug | 5 | 71.167 | 76.361 | n/a | MEASURED on the synthetic shard; production inference MODELLED |
| E | 1 × 50,000 | debug | 3 | 1,704.391 | 1,720.904 | n/a | MEASURED on the synthetic shard; production inference MODELLED |
| F | 4 × 50,000 | debug | 3 | 6,904.341 | 7,057.710 | n/a | MEASURED on the synthetic shard; production inference MODELLED |

`p50` is the scope total: the sum of that arm's per-shard DELETE p50s. `max` is the sum of the
per-shard maxima, so it is a per-shard worst-case sum, not a per-run worst case.
Debug:release ratio, arm C: 314.662 / 45.785 = **6.87×**. No debug figure is extrapolated.

> The DELETE number is **one autocommit statement per shard, run on a checkpointed byte copy** of that shard (`PRAGMA wal_checkpoint(TRUNCATE)` with the source handle dropped before `cp`). It **INCLUDES** every secondary-index maintenance that statement performs and that statement's own WAL pages. It **EXCLUDES** the erase leg's outer transaction, the cross-shard loop and shard enumeration, `ensure_shard_schema` migrate-on-touch, any batching or chunking, and any concurrent writer. **"Scope total" is the SUM of independently measured per-shard DELETE p50s** at that arm's shard count — not one erase-leg wall clock — so it omits per-shard fixed overheads (open, registry lookup, migration check) that the wiring wave must price separately. Cache state: `cp` writes the copy through the page cache, so a copy's first DELETE is a **first run on a freshly written file**, not a cold-disk measurement; `delete_cold_ms` is that first run and the p50 is over fresh copies. The source shard's pages are warm from insertion.

**Verdict.** At the census shape (1–8 shards of ≤2,000 rows) the scope-total DELETE p50 is
5.8–45.8 ms in release: not a constraint at 1,000, 2,000, 4,000 or 8,000 rows (band 1). At the
configured cap it is a record-only finding: **193.518 ms at 50,000 rows** (band 2) for one
shard, and **772.027 ms at 200,000 rows** (band 3) for four rotations at the cap. Arm F is four
rotations at the cap — a superset of the census shape, **not** a configuration bound: nothing
caps a scope's shard count and `shard_manager.rs:1378` rotates at `max_vectors_per_shard`.
Every copy's `SELECT COUNT(*)` equalled the inserted count before its DELETE, and every arm's
`remaining=0` after it, so no number is priced against a torn or short copy.

**Refuted premise (recorded, not hidden).** The blueprint pre-registered `SCAN memories` as the
plan and a "full scan defeats the index" argument. The measured plan for both COUNT and DELETE is
`MULTI-INDEX OR memories (idx_session_id, idx_session_id)` on every arm: both `OR` branches are
indexable, so the predicate does not scan. The load-bearing invariant that survives is that
COUNT and DELETE share **one** plan, which the probe asserts. The cost therefore comes from
index maintenance and row work, not from a scan; the band verdicts are unaffected, the stated
mechanism was wrong. A second pre-registered ordering is also refuted: the blueprint expected
`select_star_p50_ms > delete_p50_ms` on arm B, but `SELECT *` is 1.673 ms against a 22.428 ms
DELETE — the star statement prices row transfer and is never the DELETE's cost.

**Pre-registered non-finding (written before the run).** Every arm's scope-total `DELETE` p50 in
release in the ≤ 50 ms band → "not a constraint at N rows" per arm, and no index or batching
work is justified. This fired for A–D only; E and F are band 2 and band 3.

**What would refute this.** A release scope-total p50 for A–D above 50 ms, or a plan that is
not shared by COUNT and DELETE, or a copy whose pre-DELETE count differs from the inserted count.

## (ii) Lock ordering

**Command and output (read + probe)**

```text
strict=MigrationLocked{pid=32675} tolerant=Ok
erase_exit=0
```

The probe acquired the operation lock with its own pid, then asked the manager to resolve a write
shard. The strict resolver refused with **our own pid**; the own-tolerant resolver succeeded. The
read that settles the structural argument:

- `with_scope_write_lock` is an in-process `AsyncMutex` keyed on `(scope, scope_hash)`
  (`shard_manager.rs:269-297`) — not shared across processes.
- Both lock FILES are `create_new` → `AlreadyExists` → `Err` (`operation_lock.rs:198-214`):
  non-blocking, never a wait loop.
- `assert_no_turso_migration_in_progress` refuses on ANY live lock, with **no own-pid
  exemption** (`operation_lock.rs:142-155`).
- The capture writer takes the scope mutex first, then either retries through
  `get_write_shard_allowing_own_lock` (own pid) or returns `Deferred` (foreign pid,
  `capture.rs:196-215`).

**Verdict.** The pair **serialises; it cannot deadlock.** A deadlock needs a cycle of blocking
waits, and no path blocks on a foreign-process lock. The ordering rule the implementation must
obey: acquire the episodic gate then the turso operation lock exactly as today; resolve memory
shards with `get_write_shard_allowing_own_lock`; if a scope write lock is taken, take it AFTER
the operation lock and never block on a file lock while holding it. Capture's order is the mirror
(scope mutex, then a fail-fast file check), and both file checks are non-blocking.

**Pre-registered non-finding (written before the run).** Any blocking wait on a foreign-process
lock in either path, or the erase leg succeeding through the strict `get_write_shard` → the
ordering rule is wrong. Did not fire: the strict path refuses (measured), and no path blocks.

**What would refute this.** A probe where `get_write_shard` succeeds while the own operation lock
is held, or a read showing either lock acquired by a blocking wait.

## (iii) Pre-v2 rows

**Command and output**

```sh
bash -o pipefail -c 'cargo test --offline -p mem-bridge --test measure188_erase -- --nocapture | tee "$RAW/erase-debug.txt"'; echo "erase_exit=$?"
```

```text
v1 user_version=1
v1 has_session_id_column=false
predicate_error_form=display
predicate_error=Parse error: no such column: session_id
after_migrate user_version=4
after_migrate v1_row.session_id=sess-188
predicate_after_migrate hits=1
fallback_row_matched=true hits_after_fallback=2
erase_exit=0
```

The error carried the missing column in `Display` (`Parse error: no such column: session_id`), not
only in `Debug`.

**Verdict.** A v1 shard has no `session_id` column and the predicate fails on it. The erase leg
MUST call `ensure_shard_schema` per shard before the predicate (migrate-on-touch), after which the
shard is v4 and the v2 backfill fills `session_id` from `metadata.sessionID`. **No pre-v2 row
survives an erase that migrates first**: the migrated row matched via the `session_id = ?` arm.
The `OR (session_id IS NULL AND metadata LIKE ?)` arm is nevertheless **load-bearing, not
defensive-only** — see the refutation below.

**Reader check for current writers** (`rg -n "INSERT INTO memories|insert_args|resolve_session_id" crates src`
excluding `tests`): the insert constants are `vector.rs:49-70`, `sql.rs:186-205`,
`encryption_migrator.rs:151-165` and `src/shard_consolidation.rs:1203`. Every path that builds a
`MemoryInsert` goes through `insert_args` → `resolve_session_id` (`vector.rs:94-135`), which fills
`session_id` from metadata. `src/shard_consolidation.rs` copies the full typed cell set including
`session_id` (`INSERT_MERGED`, `:1202-1207`), so it preserves the column.

**Refuted premise (READ, not executed).** The blueprint's Step 4.7 states that every in-tree path
uses `insert_args`, and its prescribed correction says the fallback is "reachable only before
migration or from a foreign writer". `crates/mem-store/src/encryption_migrator.rs` refutes that:
its `MEMORIES_INSERT_WITHOUT_TAGS_SQL` / `MEMORIES_INSERT_WITH_TAGS_SQL` (`:151-165`) bind the
upstream column list, which has **no `session_id`** (nor `source_prompt_created_at`), and
`copy_memories` (`:196-213`) writes every source row through them while `copy_source_into_staged`
(`:271-299`) copies the source table DDL verbatim — so the column exists and is left NULL. The
plaintext→encrypted migration therefore rewrites every row as `session_id IS NULL` with
`metadata.sessionID` intact. That is exactly the row shape the probe's fallback case constructs,
and the probe shows the predicate matches it only through the `OR` arm.

**Pre-registered non-finding (written before the run).** A migrated shard still holding a
`session_id IS NULL` + metadata-`sessionID` row that the backfill did not fill, **or any in-tree
writer that produces one** → then pre-v2 rows DO survive and 188's reason string must keep the
clause. **This fired via the encryption migrator**, not via pre-v2 rows: the reason string must
keep a survival clause naming the encryption migration, and the `OR` fallback must be kept.

**What would refute this.** A probe that runs `dump_and_reload_encrypted` on a v4 shard and reads
`session_id` back non-NULL, or a version of `copy_memories` that binds `session_id`.

## (iv) One session, two agents

**Command and output**

```text
id=auto-capture-4cc5f9ad3c0ebe8f354b5982de174b20357f5f507e7c5a467d5b27f043ae0ee4
session_id=sess-shared
metadata={"source":"auto-capture","sessionID":"sess-shared","captureTimestamp":1796931518162,"promptId":"prompt-7"}
id=auto-capture-e18d9fb3dc48ad8037f1b15ff3a5846464b375952b4bde310a404debcada88c8
session_id=sess-shared
metadata={"source":"auto-capture","sessionID":"sess-shared","captureTimestamp":1796931518168,"promptId":"prompt-7"}
erase_exit=0
```

Two capture ids written into one session produced two rows, both `session_id = 'sess-shared'`,
both metadata key sets exactly `{source, sessionID, captureTimestamp, promptId}`, no key starting
with `agent`, and the predicate returned both.

**Verdict.** **Agent-blindness is not observable.** A session cannot hold an agent-distinguished
summary: `CaptureSummaryInput` has no agent field (`capture.rs:108-123`), the inbox path holds
`entry.agent_id` and drops it, and the persisted row carries no agent discriminator. "Two agents"
is expressed only as two capture ids in one session. Session-scoped erasure is therefore the
finest granularity the data supports.

**Pre-registered non-finding (written before the run).** Rows from one session carrying ANY agent
discriminator (key, column, id prefix) → agent-blindness is observable. Did not fire.

**What would refute this.** A metadata key, column, or id prefix that distinguishes two writers
into one session.

## (v) Dedupe duplicates

**Command and output (read)**

```text
130:    /// A row with the same deterministic id already existed (no write, no
132:    Replayed,
270:                                Ok(Tier1WriteOutcome::Replayed)
491:    /// The dedupe key the prompt ledger already uses: `metadata.promptId`,
968:            // A replay means the deterministic row already existed: emitting
970:            Ok(Tier1WriteOutcome::Replayed) => {
rg_exit=0
```

**Verdict.** The capture id is deterministic and is looked up **across every shard of the scope**
before any write (`capture.rs:249-276`): same scope and same session → `Replayed` (no write, no
duplicate row); a different scope or session → a structured collision failure, never an
overwrite. The dedupe note stays a note. A dedupe path does not create a row.

**Pre-registered non-finding (written before the run).** Two rows for one capture id, or a dedupe
path that creates a row → the note stops being a note. Did not fire (read, not probed).

**What would refute this.** A replay that leaves two rows for one id, or a replay path that
inserts.

## AC 3 premise — folder-owned rows

**Command and output**

```text
exact_sess188_matches=0
naive_substring_matches=1
id=md-a session_id=None metadata={"markdownRelPath":"notes/a.md","markdownContentHash":"aaa","source":"markdown"}
id=md-b session_id=Some("notes-session") metadata={"markdownRelPath":"notes/b.md","markdownContentHash":"bbb","source":"markdown","sessionID":"notes-session"}
id=md-c session_id=None metadata={"markdownRelPath":"notes/sess-188.md","markdownContentHash":"ccc","source":"markdown"}
erase_exit=0
```

Code facts that close the premise: `build_row` emits exactly three metadata keys
(`crates/mem-portability/src/markdown.rs:779-804`); frontmatter parsing yields only `id`
(`markdown.rs:275-288`); `ProductionFacts::insert_memory` passes `session_id: None` with the
serialized `build_row` metadata (`crates/mem-web/src/api/store_adapter.rs:1632-1651`).

**Verdict.** **No explicit exclusion is needed; the natural shape protects folder rows.**
A markdown row has `session_id IS NULL` and no `sessionID` metadata key, so the predicate cannot
match it. The exact pattern `%"sessionID":"<session>"%` is what makes this safe: the near-miss
row whose `markdownRelPath` contains the session id (`notes/sess-188.md`) is not matched, while a
naive `LIKE '%sess-188%'` would have matched it (measured 1). An explicit `sessionID` in folder
metadata does make a folder row reachable (measured), which is why the pattern's exactness, not
an exclusion list, is the guarantee.

**Pre-registered non-finding (written before the run).** A markdown row with a non-NULL
`session_id`, or a writer that puts `sessionID` into folder-row metadata → an explicit exclusion
is mandatory. Did not fire for the natural shape; the adversarial shape was constructed only to
prove the natural shape is the protection.

**What would refute this.** `build_row`/`insert_memory` adding a `sessionID` key, or the folder
row being written with `session_id: Some(...)`.

## Priced-step corrections

- **188 bullet 1 omits migrate-on-touch.** It prices "a walk over every shard with the predicate"
  but a v1 shard has no `session_id` column, so the erase leg MUST call `ensure_shard_schema` per
  shard before the predicate (Step 4 is the proof: `no such column: session_id`). This is an
  added required sub-step, not a new design.
- **188 bullet 4's survival clause must stay, reframed.** No pre-v2 row survives a successful
  erase that migrates first (measured). But 188's reason string must not drop the clause: the
  in-tree encryption migrator rewrites every row without `session_id`
  (`crates/mem-store/src/encryption_migrator.rs:151-165`, `:196-213`), leaving `session_id NULL`
  with `metadata.sessionID` intact. The `OR` fallback is load-bearing for exactly those rows, so
  the reason must name encryption-migrated rows as genuine survivors, not claim they cannot exist.
- **Band-2 artifact.** erase cost at 50,000 rows is known and unoptimised; this wave justified no
  index work. Measured: 193.518 ms at 50,000 rows (release, arm E, one shard).
- **Band-3 artifact.** One in-scope follow-up item belongs on 188, blocking nothing in the wiring
  wave: at four rotations at the cap the measured scope total is 772.027 ms at 200,000 rows
  (release, arm F); a chunked delete or a partial index on `session_id` is the follow-up.
- **Plan premise corrected.** The predicate is `MULTI-INDEX OR` over `idx_session_id`, not a
  `SCAN`; COUNT and DELETE share the plan (asserted). No price in 188 changes, but the mechanism
  stated for the cost does.

## Pre-registered action bands (written before the run)

Applied to the SCOPE-TOTAL `DELETE` p50 in `release`, where "scope total" is the sum of that
arm's per-shard p50s.

| Scope-total DELETE p50, release | Action, decided here and not after the fact |
| --- | --- |
| ≤ 50 ms | No work. Verdict reads "not a constraint at N rows" with N = that arm's row count; no index, no batching, and no extra sentence beyond the verdict line. |
| > 50 ms and ≤ 250 ms | Record only, and the record MUST land the artifact band 2 promises: the measured scope-total number and its N are written into 188's `## Measured` (i) line as `measured <x> ms at <N> rows`, plus one sentence in the record's `Priced-step corrections`: "erase cost at <N> rows is known and unoptimised; this wave justified no index work". Without that sentence band 2 would be indistinguishable from band 1. |
| > 250 ms and ≤ 1,000 ms | Record + one in-scope follow-up item added to 188 (a partial index on `session_id`, or a chunked delete), explicitly blocking nothing in the wiring wave; the reason-doc sentence from band 2 also lands. |
| > 1,000 ms | Constraint. The erase leg's shape (resolve-before-lock, chunked delete, or an index) must be decided before the wiring wave is priced; 188's bullet 1 is corrected in the record. |

## Pre-registered non-findings (written BEFORE any run)

| Question | Non-finding if the run shows |
| --- | --- |
| (i) | Every arm's scope-total `DELETE` p50 in release lands in the ≤ 50 ms band → the finding is "not a constraint at N rows" for each measured N, stated per arm (census shape and configured cap separately), and no index or batching work is justified. |
| (ii) | Any blocking wait on a foreign-process lock in either path, or the erase leg succeeding through the STRICT `get_write_shard` → then the pair is not merely serialising and the ordering rule is wrong. |
| (iii) | A migrated shard still holding a `session_id IS NULL` + metadata-`sessionID` row that the backfill did not fill, or any in-tree writer that produces one → then pre-v2 rows DO survive and 188's reason string must keep the clause. |
| (iv) | Rows from one session carrying ANY agent discriminator (a key, a column, an id prefix) → then agent-blindness is observable and an agent-scoped erase would be representable. |
| (v) | Two rows for one capture id, or a dedupe path that creates a row → then the dedupe note stops being a note. |
| AC 3 | A markdown row with a non-NULL `session_id`, or a writer that puts `sessionID` into folder-row metadata → then an explicit exclusion is mandatory. |

## Evidence hashes

```text
54232e572fdfbf152ef670b169cae593505a091df270c4f4f36f79c65e752604  erase-debug.txt
6237832653e1f54032f64588ccbd01aa078ed6e1eccf5c0f2e75b6e2fdebdf58  markdown.txt
5997307d6c64180ae52b34cd787cf99adf528c977f6c70b19eee8cee0a172b29  predicate-debug.txt
8f76a9b0972c4cca25fb7f7d6f7ac9fc397e3c117458e147274055426fe64188  predicate-lines.txt
fe8527c1a19d9c372e97632f85080070af5188cd4bcfffa6ddd308094b0ef0c6  predicate-release.txt
be481f27ceead38f09d97232fb607676b3d0aa686a812265af07e00f59663e60  prev2.txt
b8f7a6746f2463ffa008ca298ea1de8f120c95221232ae15afd6541fc9fe6618  two-agents.txt
```

## Not measured

- **The live root was never read.** `~/.opencode-mem/` and `~/.config/opencode/` are off limits;
  every shard here is synthetic. `example/opencode-mem/` was not touched.
- **`SELECT *` on arms E and F is `NOT-MEASURED` by design**: it materializes 0.3–1.2 GB of
  768-lane vectors, so it would price row transfer, not the predicate. It WAS measured on A–D.
  On every A–D arm the star figure tracks the COUNT figure to within 4 % and both sit an order
  of magnitude below the DELETE, so neither is the priced statement. The blueprint predicted the
  opposite ordering (`select_star_p50_ms > delete_p50_ms`); the measurement refutes that
  prediction — the DELETE is the expensive statement, not the row transfer.
- **The DELETE text is a planned constant**, not a production one: no `DELETE_…_BY_SESSION`
  exists at HEAD.
- **Arms above the census shape are constructed**, not observed.
- **The encryption-migrator row rewrite was READ, not executed** (see (iii)); it would be settled
  by running `dump_and_reload_encrypted` on a v4 shard and reading `session_id` back.
- **Dedupe (v) and the folder-row writer (AC 3) are read + static facts**, not end-to-end runs of
  the web adapter.

## Found, not changed

- `crates/mem-store/src/encryption_migrator.rs:151-165` omits `session_id` and
  `source_prompt_created_at` from its INSERT column lists while `copy_source_into_staged` copies
  the source DDL verbatim: a plaintext→encrypted migration leaves every row `session_id NULL`.
  Out of scope for this wave; recorded here because it changes 188's survival reason.
- `src/shard_consolidation.rs:1202-1207` is a fourth in-tree INSERT constant not named in the
  blueprint's list; it copies `session_id` and is value-preserving.
- The predicate's plan is `MULTI-INDEX OR`, not the pre-registered `SCAN memories`.

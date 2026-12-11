# Capture-summary erase: measurement for issue 188

Status: **measurement only** — blueprint `20261210-1904-measure-188-erase-r5`. No production
change, no ADR edit. This page records numbers and verdicts; the probes and the two regression
tests beside the crates are the gates. The review's rework added the `(iii)` execution truth, the
band distributions, the spec'd row mix, and two tests.

## Method

- Worktrees: `.tmp/scratch/w188-20261210-1904` at `52d74a8` for the first run;
  `.tmp/scratch/w188-rw` at `96e78fd` (plus this wave's probe edits) for the rework.
- `CARGO_TARGET_DIR` was isolated per run (`target-188`, then `target-188rw`); the main tree's
  target dir was never used by a probe.
- Host: Linux 6.18.67_1, AMD Ryzen 7 2700X (16 threads), 16 GiB RAM, `rustc 1.99.1`; disk
  precheck 207 GiB free on `.tmp/scratch` at start (`free_kb=216343512`), probe aborts below 20 G.
- Date: 2026-12-10 (UTC).
- Raw stdout: `.tmp/scratch/188-raw/` (first run), `.tmp/scratch/188-raw2/` (debug round 1),
  `.tmp/scratch/188-raw3/` (rework) and `.tmp/scratch/188-raw4/` (arm-C re-measurement); all
  gitignored and hashed below.
- Tracked artefacts: `measure188_predicate.rs`, `measure188_erase.rs` and this page in this
  directory; `crates/mem-store/tests/encryption_migrator_session_id.rs` and the consolidation
  regression appended to `tests/shard_consolidation.rs`.
- The two probes are `mod common;` files copied into `crates/mem-store/tests/` and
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
banded figure — and the distributions:

```sh
cd /home/opencode/Code/Personal/Rust/opencode-agents-memory
ROOT=$(pwd); export RAW=$ROOT/.tmp/scratch/188-raw CARGO_TARGET_DIR=$ROOT/.tmp/scratch/target-188
export WT=$ROOT/.tmp/scratch/w188-repro
mkdir -p "$RAW"
git worktree add --detach "$WT" HEAD
cp docs/evidence/capture-summary-erase-20261210/measure188_predicate.rs "$WT/crates/mem-store/tests/"
cp docs/evidence/capture-summary-erase-20261210/measure188_erase.rs "$WT/crates/mem-bridge/tests/"
cd "$WT"
bash -o pipefail -c 'cargo test --offline -p mem-store --test measure188_predicate -- --nocapture | tee "$RAW/predicate-debug.txt"'
bash -o pipefail -c 'cargo test --offline --release -p mem-store --test measure188_predicate -- --nocapture | tee "$RAW/predicate-release.txt"'
bash -o pipefail -c 'cargo test --offline -p mem-bridge --test measure188_erase -- --nocapture | tee "$RAW/erase-debug.txt"'
# band distributions (release only; a single run is not a band)
MEASURE188_ARMS="A:20,B:20,C:20,D:12,E:10,F:10" bash -o pipefail -c \
  'cargo test --offline --release -p mem-store --test measure188_predicate measure_188_distribution -- --exact --nocapture | tee "$RAW/variance-release.txt"'
# the two regression tests (the second is RED by design and ignored; run it explicitly)
bash -o pipefail -c 'cargo test --offline --test shard_consolidation consolidating_a_v1_source_keeps_null_session_id_in_a_v4_shard -- --exact --nocapture | tee "$RAW/consolidation-carry.txt"'
bash -o pipefail -c 'cargo test --offline -p mem-store --test encryption_migrator_session_id -- --ignored --nocapture | tee "$RAW/encryption-state.txt"'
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

**Output — release, one ladder sample (a sample, not a band; the banded figure is the
`MEASURE188_ARMS` distribution below and the table after it)**

```text
arm=A profile=release shards=1 rows=1000 n=5 select_count_p50_ms=0.390 select_star_p50_ms=0.397 delete_cold_ms=5.659 delete_shard_p50_ms=5.771 delete_p50_ms=5.771 delete_max_ms=6.189 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=B profile=release shards=4 rows=1000 n=5 select_count_p50_ms=1.605 select_star_p50_ms=1.673 delete_cold_ms=5.413 delete_shard_p50_ms=5.480 delete_p50_ms=22.428 delete_max_ms=23.260 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=C profile=release shards=8 rows=1000 n=5 select_count_p50_ms=3.328 select_star_p50_ms=3.431 delete_cold_ms=7.887 delete_shard_p50_ms=5.616 delete_p50_ms=45.785 delete_max_ms=51.887 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=D profile=release shards=1 rows=2000 n=5 select_count_p50_ms=0.903 select_star_p50_ms=0.904 delete_cold_ms=10.001 delete_shard_p50_ms=10.316 delete_p50_ms=10.316 delete_max_ms=11.339 remaining=0 band=1 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=E profile=release shards=1 rows=50000 n=3 select_count_p50_ms=108.016 select_star_p50_ms=NOT-MEASURED delete_cold_ms=192.855 delete_shard_p50_ms=193.518 delete_p50_ms=193.518 delete_max_ms=193.928 remaining=0 band=2 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
arm=F profile=release shards=4 rows=50000 n=3 select_count_p50_ms=429.296 select_star_p50_ms=NOT-MEASURED delete_cold_ms=193.555 delete_shard_p50_ms=193.175 delete_p50_ms=772.027 delete_max_ms=781.659 remaining=0 band=3 plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" delete_plan="MULTI-INDEX OR memories (idx_session_id, idx_session_id)" tags_vector=None
release_exit=0
```

**Banding rule (applies to every arm).** Bands are keyed to `band(scope-total DELETE p50 in
release)`. One process run is not a band: arm C's level moves 2.5 ms between two fresh processes on
the same host two minutes apart, and later constructions drift upward as a run accumulates dirty
pages. Every arm is therefore banded from a run distribution — N = 20–30 fresh constructions per
census arm, N = 10 for the cap arms — and **an arm takes the highest band any recorded run's p50 or
p90 reaches**. Every recorded distribution run is enumerated in *Run provenance* below with its raw
file, N, min/p50/p90/max, crossing count and a MEASURED or REPORTED label; each arm's table row is
the `188-raw3` run, except arm C, whose min/p90/max columns pool its five runs (the runs listed in
its Boundary cell, raws in the block below), and each Boundary cell carries the other runs' p50 and
crossing count. When independent observers straddle an edge, the higher band wins and the record
prints every observer's numbers; the crossing is the finding, not a footnote. The single-run line
above is the raw sample; the table below is the banded figure.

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

| Arm | Shards × rows | Profile | N | min (ms) | p50 (ms) | p90 (ms) | max (ms) | Band | Boundary | Label |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A | 1 × 1,000 | release | 20 | 5.911 | 6.139 | 6.287 | 6.632 | 1 | stable | MEASURED on the synthetic shard; production inference MODELLED |
| B | 4 × 1,000 | release | 20 | 23.624 | 24.524 | 24.883 | 25.330 | 1 | stable | MEASURED on the synthetic shard; production inference MODELLED |
| C | 8 × 1,000 | release | 20–30 per run | 45.964 | 47.750–51.361 | 48.407–52.611 | 49.902–64.963 | 2 | **boundary-straddling, run- and load-dependent**: five recorded runs — p50 47.750 (MEASURED, 0/20 over 50 ms), 49.380 (MEASURED, 6/20), 49.474 (MEASURED, 8/30), 50.272 (MEASURED, 18/30), 51.361 (REPORTED — review-2, raw not retained; 19/20) | MEASURED on the synthetic shard; production inference MODELLED |
| D | 1 × 2,000 | release | 12 | 9.607 | 9.901 | 10.401 | 10.657 | 1 | stable | MEASURED on the synthetic shard; production inference MODELLED |
| E | 1 × 50,000 | release | 10 | 172.734 | 176.156 | 177.453 | 177.985 | 2 | stable (29.5 % under 250) | MEASURED on the synthetic shard; production inference MODELLED |
| F | 4 × 50,000 | release | 10 | 698.996 | 705.283 | 710.787 | 714.462 | 3 | stable (29.5 % under 1,000) | MEASURED on the synthetic shard; production inference MODELLED |
| A | 1 × 1,000 | debug | 5 | — | 38.803 | — | 39.002 | n/a | single sample | MEASURED on the synthetic shard; production inference MODELLED |
| B | 4 × 1,000 | debug | 5 | — | 156.574 | — | 158.202 | n/a | single sample | MEASURED on the synthetic shard; production inference MODELLED |
| C | 8 × 1,000 | debug | 5 | — | 314.662 | — | 322.692 | n/a | single sample | MEASURED on the synthetic shard; production inference MODELLED |
| D | 1 × 2,000 | debug | 5 | — | 71.167 | — | 76.361 | n/a | single sample | MEASURED on the synthetic shard; production inference MODELLED |
| E | 1 × 50,000 | debug | 3 | — | 1,704.391 | — | 1,720.904 | n/a | single sample | MEASURED on the synthetic shard; production inference MODELLED |
| F | 4 × 50,000 | debug | 3 | — | 6,904.341 | — | 7,057.710 | n/a | single sample | MEASURED on the synthetic shard; production inference MODELLED |

`p50` is the scope total of one construction: the sum of that construction's per-shard DELETE p50s.
`max` is the largest construction's scope total, not the sum of per-shard maxima. All release
figures are ms, fresh construction per row, five fresh copies per shard. C's row pools five
recorded runs from three observers; the ranges are min-to-max across them and each run's own p50
and crossing count is in the Boundary cell. The spread is host I/O state: within one run the last ten
constructions crossed the edge more often than the first twenty (6/10 vs 2/20), and a second fresh
process two minutes later began at a higher level with no change to the binary or the construction.
Debug:release ratio, arm C (single-sample p50s): 314.662 / 45.785 = **6.87×**; against the banded
p50 range, 314.662 / 49.380 = **6.37×** (to 51.361 = **6.13×**). No debug figure is extrapolated.

**Run provenance.** Every recorded distribution run, with the raw that holds it. Figures are
min/p50/p90/max in ms; the crossing count is constructions whose scope-total p50 exceeded 50 ms;
`REPORTED` means the raw is not retained and the run is second-hand.

- `.tmp/scratch/188-raw2/variance-release.txt` (C, D, E) and
  `.tmp/scratch/188-raw2/variance-rest-release.txt` (A, B, F), debug round 1, pre-fix row mix
  (A/B/C at the spec'd 10 %, D at 5 %, E/F at 0.2 % — the *Row mix* paragraph's upper bound) — MEASURED:
  A 5.623/5.793/6.002/6.048, N 20, 0/20; B 22.830/23.649/24.268/24.805, N 20, 0/20;
  C 45.964/47.750/48.407/49.902, N 20, 0/20; D 10.210/10.418/10.527/10.659, N 12, 0/12;
  E 189.011/192.031/195.676/196.626, N 10, 10/10; F 770.815/781.292/781.947/785.191, N 10, 10/10.
- `.tmp/scratch/188-raw3/variance-release.txt`, this wave's rework at the spec'd 10 % mix — MEASURED,
  and the source of every non-C table row: A 5.911/6.139/6.287/6.632, N 20, 0/20; B
  23.624/24.524/24.883/25.330, N 20, 0/20; C 48.033/49.380/50.532/52.461, N 20, 6/20; D
  9.607/9.901/10.401/10.657, N 12, 0/12; E 172.734/176.156/177.453/177.985, N 10, 10/10; F
  698.996/705.283/710.787/714.462, N 10, 10/10.
- `.tmp/scratch/188-raw4/dist-r2-run1.txt` — MEASURED: A 5.884/6.127/6.526/6.668, N 20, 0/20;
  C 48.030/49.474/50.651/51.064, N 30, 8/30; D 9.580/9.746/9.881/9.918, N 12, 0/12.
- `.tmp/scratch/188-raw4/dist-r2-run2-C30.txt` — MEASURED: C 47.991/50.272/51.349/64.963, N 30,
  18/30.
- `.tmp/scratch/188-raw2/mix10-release.txt` — MEASURED: E-mix10 172.458/175.419/(p90 not
  recorded)/178.345, N 5 — the 10 %-mix spot check the *Row mix* paragraph cites.
- review-2's run (`.tmp/scratch/r2/raw/`, empty on disk and absent from the hashes below) —
  **REPORTED**, second-hand: C 49.420/51.361/52.611/61.589, N 20, 19/20; A p50 6.336, max 7.041.
- `.tmp/scratch/188-raw/predicate-release.txt`, the first run — the single-sample ladder at `:77-88`
  (one construction per arm), not a distribution, so it enters no band. Review-1's rerun
  (`.tmp/scratch/review-raw/predicate-release-rerun.txt`) is a single sample too: C
  `delete_p50 55.133`, `delete_max 59.881`, band 2 — no distribution, so it enters no band.

> The DELETE number is **one autocommit statement per shard, run on a checkpointed byte copy** of that shard (`PRAGMA wal_checkpoint(TRUNCATE)` with the source handle dropped before `cp`). It **INCLUDES** every secondary-index maintenance that statement performs and that statement's own WAL pages. It **EXCLUDES** the erase leg's outer transaction, the cross-shard loop and shard enumeration, `ensure_shard_schema` migrate-on-touch, any batching or chunking, and any concurrent writer. **"Scope total" is the SUM of independently measured per-shard DELETE p50s** at that arm's shard count — not one erase-leg wall clock — so it omits per-shard fixed overheads (open, registry lookup, migration check) that the wiring wave must price separately. Cache state: `cp` writes the copy through the page cache, so a copy's first DELETE is a **first run on a freshly written file**, not a cold-disk measurement; `delete_cold_ms` is that first run and the p50 is over fresh copies. The source shard's pages are warm from insertion.

**Verdict.** At the census shape (1–8 shards of ≤2,000 rows) the scope-total DELETE p50 spans
5.9–51.4 ms in release. Arms A, B and D are band 1 in every recorded run (A p50 6.127–6.139, max
6.668; B p50 24.524, max 25.330; D p50 9.746–9.901, max 10.657; the reviewer's independent A run
is REPORTED p50 6.336, max 7.041 — same band). **Arm C is band 2 and boundary-straddling**: five
recorded runs give p50 47.750 / 49.380 / 49.474 / 50.272 / 51.361 with 0/20, 6/20, 8/30, 18/30 and
19/20 constructions over the 50 ms edge — the last is **REPORTED** (review-2; its raw is not on
disk), the other four are MEASURED. The level is host I/O state, not the predicate — the same
binary and construction moved 0.8 ms between two fresh processes two minutes apart, and within one
run the last ten constructions were slower than the first twenty (6/10 vs 2/20 over the edge) as
dirty pages accumulated. Band 2 prescribes "record only": no index, no batching, which is the
action the whole census shape takes anyway. At the configured cap it is a record-only finding:
**176.156 ms at 50,000 rows** (band 2; N = 10, 172.734–177.985) for one shard, and **705.283 ms at
200,000 rows** (band 3; N = 10, 698.996–714.462) for four rotations at the cap. Arm F is four
rotations at the cap — a superset of the census shape, **not** a configuration bound: nothing caps
a scope's shard count and `shard_manager.rs:1378` rotates at `max_vectors_per_shard`. Every copy's
`SELECT COUNT(*)` equalled the inserted count before its DELETE, and every arm's `remaining=0`
after it, so no number is priced against a torn or short copy.

**Row mix (MEASURED; the pre-fix probe deviated from the spec, and that made E/F an upper bound).**
The captured single-run lines above come from a probe whose mix was
`index < 5 + 1_000 && index % 10 == 0`: a fixed ~100 foreign-session rows at every arm — 10 % at
1,000 rows, 5 % at 2,000, 0.2 % at 50,000. E and F therefore priced the `session_id IS NULL` branch
at 0.2 %, not the spec'd 10 %. The tracked probe now uses `rows / 10`; the distributions above are
that corrected mix. At the spec'd mix arm E is p50 176.156 (172.734–177.985, N = 10), **8.3 %
below** the pre-fix 192.031 — fewer NULL rows is cheaper — and F is 705.283, below the pre-fix
781.292. Bands do not move (E band 2; F band 3). The review's independent 10 %-mix spot check
(175.419) agrees with this figure.

**`remaining=0` is row coverage, not `OR` coverage.** The column arm alone satisfies it, so the
predicate probe does not exercise the `OR` arm. That is acceptable here because the probe prices
cost: `OR` coverage is proven by `measure188_erase.rs` (`fallback_row_matched=true`; disabling the
`OR` arm makes it fail `left 1, right 2`) and by the consolidation carry in (iii) (the staged row
matches only through `session_id IS NULL AND metadata LIKE ?`). A reader must not take
`remaining=0` as evidence for the fallback.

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
work is justified. This fired for A, B and D; C lands on the edge and is band 2 by the
observer-straddle rule; E and F are band 2 and band 3 at the configured cap.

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
The `OR (session_id IS NULL AND metadata LIKE ?)` arm is nevertheless **required, not
defensive-only**, and this record names exactly one in-tree reason: consolidation of a v1 source
(below, EXECUTED). The encryption conversion of a shard whose stored DDL already carries
`session_id` is **not** a second justification: the erase leg's mandatory `ensure_shard_schema`
fails (`duplicate column name: session_id`), so no predicate runs on that shard at all and the
`OR` arm cannot be what rescues it. That state is a defect that blocks erasure until the migrator
is fixed (issue 189); either fix (bind `session_id` from the source column, or tolerate the
present column and let the v2 backfill run) makes the `OR` arm unnecessary for those rows.

**Reader check for current writers** (`rg -n "INSERT INTO memories|insert_args|resolve_session_id" crates src`
excluding `tests`): the insert constants are `vector.rs:49-70`, `sql.rs:186-205`,
`encryption_migrator.rs:151-165` and `src/shard_consolidation.rs:1203`. Every path that builds a
`MemoryInsert` goes through `insert_args` → `resolve_session_id` (`vector.rs:94-135`), which fills
`session_id` from metadata. `src/shard_consolidation.rs` writes `session_id` verbatim
(`INSERT_MERGED`, `:1202-1207`), so a **v2+ source** keeps its values. A **v1 source** does not:
`read_source` (`:1414-1440`) projects the absent column as NULL and `INSERT_MERGED` copies that
NULL into a freshly created **v4** shard (EXECUTED: `user_version=4`, `OR`-only match 1,
migrate-on-touch a no-op).

**Refuted premise (READ, then EXECUTED).** The blueprint's Step 4.7 states that every in-tree path
uses `insert_args`, and its prescribed correction says the fallback is "reachable only before
migration or from a foreign writer". Three claims were put to execution; two fell.

1. *"The encryption migrator leaves every row `session_id IS NULL` with metadata intact."* False as
   a universal. `crates/mem-store/src/encryption_migrator.rs` binds the upstream 16-column lists
   (`:151-165`, no `session_id`) while `copy_source_into_staged` (`:271-299`) copies the source DDL
   verbatim, so the outcome splits by source DDL:
   - **Upstream DDL (no column):** the staged file has no `session_id`; the predicate errors
     (`Parse error: no such column: session_id`); `ensure_shard_schema` returns `Ok(4)` and the v2
     backfill fills `session_id = "sess-188"`; `OR`-only count **0**. The `OR` arm is unused.
   - **Current-build DDL (column present, `user_version` 0):** the staged column exists with
     all-NULL values (the 16-column INSERT drops even values the source carried). **Before any
     migration attempt** the predicate matches that row only through the `OR` arm (`OR`-only 1);
     then the erase leg's mandatory `ensure_shard_schema` **fails** `batch statement 0 failed:
     Parse error: duplicate column name: session_id`, so in the erase leg itself no predicate
     runs at all and the `OR` arm is never consulted. This is a **defect that blocks erasure**
     (the migrator's DDL copy and its INSERT list disagree), fixed by the migrator in issue 189 —
     not a second justification for the fallback.
2. *"Shard consolidation preserves the column."* False for a v1 source. EXECUTED: a v1 source
   holding `metadata.sessionID` lands in a fresh **v4** staged shard with `session_id = NULL`,
   metadata intact, `PRAGMA user_version = 4`; `get_memories_by_session_id("sess-188")` returns 1
   hit and `session_id IS NULL AND metadata LIKE ?` counts **1**. A second `ensure_shard_schema` is
   a no-op (`Ok(4)`; the one-shot v2 backfill never re-runs), so the row survives every later
   migrate-on-touch. **A root that has run all current migrations can hold NULL-`session_id` +
   metadata-`sessionID` rows**, created by consolidating a v1 source.

3. *"The fallback is reachable only before migration."* Refuted by 2, which is post-migration.

**What would refute this.** A consolidation of a v1 source whose absent `session_id` is read as
anything but NULL, or an `ensure_shard_schema` that re-runs the v2 backfill on a v4 file.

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
- **188 bullet 4's survival clause must stay; its stated cause changes.** No pre-v2 row survives an
  erase that migrates first (measured). The clause stays for one reason: consolidating a v1 source
  projects the absent column to NULL and writes it into a fresh **v4** shard (EXECUTED:
  `session_id NULL`, `user_version 4`, `OR`-only match 1, migrate-on-touch a no-op). The encryption
  migrator is **not** a second justification: on a current-build DDL its staged file keeps the
  column NULL and `ensure_shard_schema` fails `duplicate column name: session_id`, so that shard
  cannot be erased at all until the migrator is fixed (EXECUTED; issue 189); on an upstream DDL the
  backfill fills the column and the `OR` arm is unused (EXECUTED, `OR`-only 0). 188's reason names
  **consolidation-derived rows**; the migrator defect is a blocking follow-up that touches no
  price in the wiring wave.
- **Band-2 artifact.** erase cost at 50,000 rows is known and unoptimised; this wave justified no
  index work. Measured: 176.156 ms p50 at 50,000 rows (N = 10, range 172.734–177.985, release, arm
  E, one shard, spec'd 10 % row mix); 188's `## Measured` line records
  `measured 176.156 ms at 50,000 rows`. The census-shaped band-2 arm states the same artifact at its
  own N: 51.361 ms p50 at 1,000 rows (arm C, highest observed run, **REPORTED** — review-2's raw is
  not on disk; the four MEASURED runs reach 50.272 at 18/30), and 188's (i) line records
  `measured 51.361 ms at 1,000 rows`.
- **Band-3 artifact.** One in-scope follow-up item belongs on 188, blocking nothing in the wiring
  wave: at four rotations at the cap the measured scope total is 705.283 ms p50 at 200,000 rows
  (N = 10, range 698.996–714.462, release, arm F); a chunked delete or a partial index on
  `session_id` is the follow-up.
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

Rework raw stdout (`.tmp/scratch/188-raw3/`, at `96e78fd` + this wave's probe edits):

```text
9c69a9bb9d9ac284b0dc6393da14199d8c750c860c9b8b8e8353dc9389e77db1  consolidation-carry.txt
91e709ba7eb38b56101e03b54b141b1c3b6c699abdc7644891348bc620db5035  encryption-branches.txt
5227f47226a3b839fc2119c54c5a7a4f85bac7a53a31970817a64f13bdef8dc4  encryption-state.txt
5f895825da2bc4edc938a3c960e8b59a809cd72d5edf05905119299d5e3fa543  variance-release.txt
```

Arm-C re-measurement raw stdout (`.tmp/scratch/188-raw4/`, at `226146a` + this wave's probe edits):

```text
a67474ba4cb0214d14a64712e5f6b356b81b7cbb9966e263e9325b4e8531118c  dist-r2-run1.txt
8f4bd1bcb683b543236a5d8cb30cfda7d5c5e9b912762c90718bfb3da98ffce8  dist-r2-run2-C30.txt
```

Debug round-1 raw stdout (`.tmp/scratch/188-raw2/`, pre-fix row mix; holds the A/B/D/E/F runs that
enter no table row and the 47.750 C run):

```text
45d1e65dc6b53cae86e70a12686515fd502c893a3ab9748dc9a2c87a19cb5939  consolidation-carry.txt
425f2e1568600c0c0af4327380e124f69ac9e23ee539ece079037bf1762dc9ca  encryption-state.txt
3f7f3a71a55e711e0fc577f2b35a9e7edde037f7695fbfa747bcfcf9ccb34026  mix10-release.txt
daca5de7c2238b8bfc23885edf25d9f424ee70cef16cec5205845a251c15c1a1  variance-release.txt
8f5a515cfad04a1df365fd07f4f2f541978b45e60e75b70e0b05823b4529bf20  variance-rest-release.txt
```

Review-1 rerun, single samples (`.tmp/scratch/review-raw/`; the C sample cited in *Run provenance*):

```text
d3029128ad9067fef82c4ee2323e293686a0538c35a3405b30957102a824ecb7  predicate-release-rerun.txt
```

**Scope deviation (recorded for the gate).** The blueprint's Step 8/Step 9 gates ("additive only",
"exactly four paths") were superseded for the review rework by review-1's FIX PRESCRIPTION C/D;
the rework commit `226146a` touches five paths and rewrites issue 188's `:51/:53/:60`, and the
follow-up `93d27bb` touches four (issue 188, issue 189, the encryption test, this page), so
`52d74a8..93d27bb` carries **seven** paths; this review-3 follow-up adds issue 190 (this page is
already counted), so at HEAD the wave carries **eight**. The ledger row `WAIVER` is the authority
for that change.

## Not measured

- **The live root was never read.** `~/.opencode-mem/` and `~/.config/opencode/` are off limits;
  every shard here is synthetic. `example/opencode-mem/` was not touched.
- **`SELECT *` on arms E and F is `NOT-MEASURED` by design**: it materializes 0.3–1.2 GB of
  768-lane vectors, so it would price row transfer, not the predicate. It WAS measured on A–D.
  On every A–D arm the star figure tracks the COUNT figure to within 5 % and both sit an order
  of magnitude below the DELETE, so neither is the priced statement. The blueprint predicted the
  opposite ordering (`select_star_p50_ms > delete_p50_ms`); the measurement refutes that
  prediction — the DELETE is the expensive statement, not the row transfer.
- **The DELETE text is a planned constant**, not a production one: no `DELETE_…_BY_SESSION`
  exists at HEAD.
- **Arms above the census shape are constructed**, not observed.
- **The encryption-migrator rewrite and the consolidation carry were EXECUTED** in a scratch
  worktree on every source state (see (iii)): upstream DDL → column absent, backfilled on
  migrate-on-touch, `OR`-only 0 (arm unused); current DDL → column present with NULLs,
  `ensure_shard_schema` fails `duplicate column name: session_id`, so erasure is blocked and the
  predicate never runs (the `OR` arm is not the rescue); v1 source consolidated → v4 shard with
  NULL `session_id`, `OR`-only 1, migrate-on-touch a no-op.
- **Dedupe (v) and the folder-row writer (AC 3) are read + static facts**, not end-to-end runs of
  the web adapter.

## Found, not changed

- Fixed by issue 189 — see the Addendum. `crates/mem-store/src/encryption_migrator.rs:151-165` omits `session_id` and
  `source_prompt_created_at` from its INSERT column lists while `copy_source_into_staged` copies
  the source DDL verbatim. On an upstream-DDL source the v2 backfill repairs the result; on a
  current-DDL source it does not — the file keeps the column all-NULL and `ensure_shard_schema`
  fails `duplicate column name: session_id`. Out of scope for this wave; it is a real defect (the
  migrator's DDL copy and its INSERT list disagree) and it changes 188's survival reason.
- `src/shard_consolidation.rs:1202-1207` is a fourth in-tree INSERT constant not named in the
  blueprint's list; it copies `session_id` and is value-preserving.
- The predicate's plan is `MULTI-INDEX OR`, not the pre-registered `SCAN memories`.

## Addendum — issue 189 fixed (2026-12-11, 09ab4c1)

The (iii) executed output and every verdict above stand as measured at the recorded checkout; this
section adds no measurement and rewrites nothing. `crates/mem-store/src/encryption_migrator.rs` now
copies `PRAGMA user_version` from the source shard to the staged file and binds `session_id` /
`source_prompt_created_at` from the source's own columns when its DDL carries them (probed with
`PRAGMA table_info(memories)`), so the staged file keeps the source's schema, values and stamp. The
current-DDL branch no longer blocks erasure; both contract tests in
`crates/mem-store/tests/encryption_migrator_session_id.rs` pass
(`cargo test -p mem-store --test encryption_migrator_session_id` — 2 passed), including the upstream
16-column source that still gets its `session_id` from the v2 metadata backfill. Recorded by issue
189 (`.scratch/rust-port/issues/189-encryption-migrator-drops-session-id.md`).

## Addendum — issue 188 shipped the erase leg (2026-12-11, c1c33e8)

The planned `DELETE_MEMORIES_BY_SESSION` / `COUNT_MEMORIES_BY_SESSION` pair is now shipped
(`crates/mem-store/src/session_erase_sql.rs`) with `ShardManager::delete_memories_by_session`, and
`purge_session` runs it as its `memories` leg (blueprint `20261211-1032-issue188-erase-wiring-r4`).
Every figure above stands; the "planned constant" bullet is superseded — a constant with no caller
is a plan, and the leg is what this wave priced.

# 189 — encryption migrator drops `session_id` and blocks migrate-on-touch

Status: ready-for-agent — file first; the RED contract test at
`crates/mem-store/tests/encryption_migrator_session_id.rs` is its acceptance criterion.
Filed: 2026-12-10 by the issue-188 measurement wave (blueprint `20261210-1904-measure-188-erase-r5`,
review-2), from the executed defect in `docs/evidence/capture-summary-erase-20261210/MEASUREMENT.md`
(iii).

## The defect

`crates/mem-store/src/encryption_migrator.rs` writes every row through the 16-column upstream
INSERT list (`:151-165`, no `session_id`) while `copy_source_into_staged` (`:271-299`) copies the
source DDL verbatim and never copies `PRAGMA user_version`. On a source whose DDL already carries
`session_id` the staged file therefore has the column all-NULL, and the ready-gate
`ensure_shard_schema` fails `batch statement 0 failed: Parse error: duplicate column name:
session_id`; the erase leg cannot run on that shard at all.

Evidence: `MEASUREMENT.md` (iii) — `branch1_current_ddl: … ensure_shard_schema=Err(duplicate
column name: session_id) … or_only_after=1`, raw `188-raw3/encryption-branches.txt`
(sha256 `91e709ba7eb38b56101e03b54b141b1c3b6c699abdc7644891348bc620db5035`). The ignored contract
test reproduces the same panic.

## Fix (either satisfies the contract)

1. Choose the INSERT column list from `PRAGMA table_info(memories)`: bind `session_id` (and
   `source_prompt_created_at`) when the source has them; or
2. make the v2 migration tolerate an already-present column at `user_version` 0 so the backfill
   runs.

## Acceptance

`cargo test -p mem-store --test encryption_migrator_session_id` exits 0 with the `#[ignore]`
REMOVED, and `cargo test --workspace` stays green. Remove the ignore attribute in the fixing
commit; the attribute's reason names this issue.

## Run today (RED)

`cargo test -p mem-store --test encryption_migrator_session_id -- --ignored --nocapture`

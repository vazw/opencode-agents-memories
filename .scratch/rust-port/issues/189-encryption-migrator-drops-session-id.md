# 189 — encryption migrator drops `session_id` and blocks migrate-on-touch

Status: done — 2026-12-11 — commits 09ab4c1, 92b61a2; acceptance and evidence under ## Comments.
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

## Comments

- **Fix (commit 1, `09ab4c1`)** — `crates/mem-store/src/encryption_migrator.rs`:
  `copy_source_into_staged` copies `PRAGMA user_version` from the source to the staged file (last,
  after the tables and indexes, so a partially copied file never claims a version its schema lacks),
  and `copy_memories` reads `PRAGMA table_info(memories)` and appends `session_id` /
  `source_prompt_created_at` to the SELECT list, both INSERT lists and the bound params, only when
  the source carries them. The appended identifiers are the two fixed literals; `table_info` values
  are compared, never interpolated.
- **Acceptance (commit 1)** — `cargo test -p mem-store --test encryption_migrator_session_id` →
  `test result: ok. 2 passed; 0 failed; 0 ignored`. `encryption_migration_preserves_session_id`
  prints `encryption_migration: before=Some("sess-column") after=Some("sess-column")
  user_version=4`; `encryption_migration_backfills_session_id_for_upstream_ddl` passes (staged
  `user_version` 1 → `ensure_shard_schema` 4, column `sess-meta` from the v2 backfill). The
  `#[ignore]` was removed in this commit, never separately.
- **Workspace** — `cargo test --workspace` exit 0; `cargo fmt --all --check` exit 0; both
  `.githooks/pre-commit` clippy gates exit 0.
- **Mutation gates** (each applied, observed RED, reverted; source restored byte-identical):
  - Row 1 — `session_id` fragment removed from `extra_columns`, `extra_placeholders` and the push
    together: `left: None` vs `right: Some("sess-column")` (the column stays NULL; no bound-param
    error).
  - Row 1b — metadata re-derivation (`parse_session_id_from_metadata`): `left: Some("sess-meta")` vs
    `right: Some("sess-column")` — the rejected option 2 is observably wrong.
  - Row 2 — the `set_user_version_sql` execute deleted: staged version `left: 0` vs `right: 4`.
  - Row 3 — `source_prompt_created_at` fragment and push removed together: `stamp_of(..)`
    `left: None` vs `right: Some(1234567890)`.
  - Row 4 — `params.insert(3, …)` → `params.insert(4, …)`:
    `dump_and_reload_encrypted: Turso { message: "Conversion error: Invalid vector value" }` (the
    second `vector32(?)` bind received `container_tag`).
  - Step 4 gate — the `if has_session_id` gate dropped so extras are always appended: the
    upstream-DDL test REDs `Parse error: no such column: session_id`.
- **Evidence** — `docs/evidence/capture-summary-erase-20261210/MEASUREMENT.md`, section `## Addendum
  — issue 189 fixed (2026-12-11, 09ab4c1)`; issue 188's `## Measured` carries one pointer line. The
  docs commit is `92b61a2` (addendum + pointers + this digest); the follow-up
  `docs(issues): record issue 189 close-out shas` commit only records the shas.

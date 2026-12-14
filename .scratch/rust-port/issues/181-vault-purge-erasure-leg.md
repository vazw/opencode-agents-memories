# 181 — the vault tier has no purge erasure path (ADR-0012 D-11, D-13 … D-16)

Status: done — 2026-12-14 — 8c1ca36 — the vault purge erasure leg shipped 2026-12-08; closed on the
evidence in ## Comments, re-derived at `f5670e0`. Design authority: `docs/adr/0012-vault-key-custody.md`
(W8 amendment, D-11 and D-13 … D-16); the shared lock is W8c.
Filed: 2026-12-08 by the W8b planning session, from the ADR's own statement of the gap and the live defect the
tree names at `crates/mem-bridge/src/purge.rs:168-172`.

## The defect

`VaultStore::put` has existed since W8a (`crates/mem-vault/src/store.rs:212`); nothing erases what it writes.
A purge leaves vault rows on disk and says so: the `not_erased` vault entry answers `erased: "Unknown"`
(`crates/mem-bridge/src/purge.rs:168-172`, `crates/mem-bridge/src/sweep.rs:23`). That is honest but permanent —
`Unknown` is scoped to the vault only until W8b ships the leg (ADR-0019 D-19-9,
`docs/adr/0019-erasure-posture.md:257`), and D-9 forbids a production deployment until the leg lands. The vault is
the tier ADR-0010 D-3 reserves for verbatim bytes, "precisely where a user's secrets would live"
(`docs/adr/0012:461-467`), so a surviving copy makes the purge's erasure promise false for the most sensitive tier.

## What is already decided (do not redesign)

All five obligations are in `docs/adr/0012-vault-key-custody.md`:

- **D-13** (`:488-523`) — the leg reports row counts **plus a read-back inside the same lock**; a non-zero
  remainder is `PurgeError::Failed`; an absent scope is `SkippedNoDatabase`, never `Ran` with zero, and a purge
  never creates a vault; the same-root refusal carries forward.
- **D-14** (`:525-550`) — "erased" means **logical deletion**; the two residuals (ciphertext pages/WAL, and
  key-holder recovery) are named; no `VACUUM`, no `secure_delete`.
- **D-15** (`:552-600`) — **derive** the scope from `resolve_project_scope(project_id, &resolver)`, the same site
  the feeder uses; the operator's explicit list is an **override** and a named scope that does not resolve, or
  whose key material is missing, is a refusal; `{storage_root}/vault/` is **enumerated** and every present scope
  the leg did not address is **reported** in the per-run report, never refused. No `project_id → scope_hash`
  table (D-2).
- **D-16** (`:602-630`) — the **session ref is the only ref erased**; the `match` on `VaultSourceKind` is
  exhaustive with one arm per variant; `Milestone`/`Fact` get no eraser (no producer); `Manual` is **not
  purgable** and that class is declared through `not_erased`.
- **D-17** (`:632-663`) — already implemented: `source_ref` is required (`55f16da`). The leg reads that string.

**D-18** (`:665-721`) is W8c, which ships the per-scope lock, the rekey, `recover_rekey` and the purge-side
`PurgeError::Busy` refusal in one change. W8b must not add a lock or a refusal that can never be reached.

## Proposed change (blueprint `20261208-0548-vault-purge-leg-r4`, `50ab8fe77121`)

- `mem-vault`: `scopes::{is_valid_scope, scope_present, scope_key_present, enumerate_scopes}` and
  `VaultStore::erase(scope, source_ref) -> VaultEraseOutcome`, with `VaultEraseReport { matched, erased,
  remaining }`; the read-back re-counts the same bound predicate on the same open handle.
- `mem-bridge`: `purge_source_ref(VaultSourceKind, id) -> Option<String>` (exhaustive catalog), a vault leg in
  `purge::erase_locked` under the two existing locks, `PurgeRequest.vault_scopes`, `VaultPurgeReport` /
  `VaultScopeCounts` / `VaultLeg`, `PurgeError::InvalidVaultScope`, and a `--vault-scope` CLI flag.
- The standing `NOT_ERASED` vault row moves from `Erased::Unknown` to `Erased::No`, its reason naming the
  `manual:` class, the unaddressed scopes and D-14's residuals. `Erased::Unknown` keeps its variant and loses
  its producer. `Yes` stays unreachable: D-14 leaves ciphertext-page and key-holder residuals, and what `Yes`
  is worth changes at W8c.

## Acceptance criteria

1. A real purge through a real `VaultStore` erases every row whose `source_ref` equals the feeder's
   `session:{project}:{session}:{agent}` string in the derived scope, leaves another session's rows and every
   `manual:` row, and reports `matched == erased`, `remaining == 0`.
2. A DELETE that does not take effect (mutant: replaced by a no-op) is detectable: `erased` drops and
   `remaining` rises; the bridge refuses with `PurgeError::Failed`.
3. A purge never creates a vault: an absent addressed scope reports `SkippedNoDatabase` and no directory, key
   or database appears.
4. The derived scope is the addressed default; an unrelated present scope is listed in `unaddressed` and never
   opened; an override scope is erased in addition, an invalid override is a 64 refusal and an unresolvable one
   (no database, or no key material) is a 74 refusal — both before any lock or delete.
5. Only `Session` refs are erasable (exhaustive `match`, no wildcard); `manual:` content survives.
6. `vault.db`, the key file and the marker exist after a purge (rows only; D-14).
7. `purge.completed` and `sweep.completed` show the vault row as `No` with a reason naming the residual, and no
   tier answers `Unknown`.
8. No `Cargo.toml` change; `web-ui/` untouched (class census `254/227/22/5/0`, `205/205` unchanged);
   `~/.opencode-mem/` and `example/` untouched.

## Explicitly out of scope

The rekey, `recover_rekey`, the per-scope lock and the purge-side rekey refusal (all W8c, D-18); key-generation
destruction; `VACUUM`/`secure_delete`; physical-erasure claims; a `project_id → scope_hash` table; milestone/fact
ref erasers; sweeping `Manual` content; secret detectors; `web-ui/` and `mem-web`.

## Inverted world — what would close this as "not a defect"

A superseding ADR that withdraws D-11's erasure obligation or moves it to another wave, or a shipped leg
equivalent to the above. The second holds: `crates/mem-vault/src/store.rs:412` is `VaultStore::erase`, landed by
`8c1ca36` and exercised by `crates/mem-vault/tests/vault_erase.rs` and `crates/mem-bridge/tests/purge_vault.rs`.
No ADR withdraws D-11.

## Evidence

- `docs/adr/0012-vault-key-custody.md:16-19`, `:431-467` (D-11), `:488-630` (D-13…D-16), `:665-714` (D-18 waves).
- `docs/adr/0019-erasure-posture.md:257-274` (D-19-9), `:345` (A10 inventory row), `:371` (B11).
- `crates/mem-bridge/src/purge.rs:1-59`, `:114-199`, `:238-353`, `:464-495`; `crates/mem-bridge/src/sweep.rs:20-24`.
- `crates/mem-vault/src/store.rs:7-9`, `:113-210`; `crates/mem-vault/src/lib.rs:44-52`;
  `crates/mem-vault/CONTEXT.md:95-104`.
- `crates/mem-bridge/src/vault_source_ref.rs:1-30`; `crates/mem-bridge/src/vault_feeder.rs:62-71`, `:167-173`.
- Issue 173 (`173-purge-report-does-not-name-the-vault-tier.md`) is what made the tier visible; this issue is the
  leg that makes its answer establishable.

## Comments

- **2026-12-14 — closed. The leg shipped at `8c1ca36`** (`feat(mem-vault): ship the vault purge erasure leg (W8b)`,
  2026-12-08 06:46Z, 17 files, +1590/−152), an ancestor of HEAD `f5670e0`. This wave changed documentation only:
  no production code, no test, no `Cargo.*`. The design record is the approved blueprint
  `20261208-0548-vault-purge-leg-r4` (`sha256=50ab8fe77121`), which this entry cites rather than re-plans. The
  `Filed:` preamble, `## The defect` and `## Evidence` all record the 2026-12-08 filing state; their
  present-tense claims and line references are historical. Current pointers: `NOT_ERASED` is
  `crates/mem-bridge/src/purge.rs:281-297` (three tiers, all `No`); the `not_erased` lines the `Filed:` preamble
  and `## The defect` place at `purge.rs:168-172` are now the `VaultLeg` enum at `:165-172`; `VaultStore::erase`
  is `crates/mem-vault/src/store.rs:412`; ADR-0012's decisions are D-11 `:459`, D-13 `:516`, D-14 `:553`, D-15
  `:580`, D-16 `:630`, D-18 `:693`; and ADR-0019's A10 is `:364` and B11 `:390`.
- **The report surface was renamed after the leg landed.** `24e4903` (`refactor!: rename the encrypted tier to
  verbatim (Phase 0, presentation)`, 2026-12-08 10:04Z) emits `verbatim_leg` / `verbatim` in `purge.completed`,
  not r4's `vault_leg` / `vault`. `crates/mem-bridge/tests/purge_cli.rs:1981` and `:2303` assert the old keys are
  **absent**, so the absence assertion is the rename's guard. `--verbatim-scope` is primary and `--vault-scope` a
  permanent alias; `PurgeRequest.vault_scopes` kept its name. `NOT_ERASED` is three entries
  (`crates/mem-bridge/src/purge.rs:281-297`): `memories-shard`, `milestones-recap` and `mem-verbatim`, the last
  answering `Erased::No` with r4's reason text byte-identical.

Acceptance, re-derived at `f5670e0` on 2026-12-14; the counts are measured here, not inherited from r4. Every
suite below reports `0 failed`.

| r4 criterion | Named test / command | Observed |
| --- | --- | --- |
| D-13 counts + read-back | `test_vault_erase_reports_counts_and_a_zero_read_back` — `cargo test -p mem-vault --test vault_erase` | 5 passed |
| D-13 exact predicate | `test_vault_erase_leaves_rows_of_another_source_ref` — same | 5 passed |
| D-13 no-create | `test_vault_erase_skips_an_absent_scope_without_creating_it` — same | 5 passed |
| D-13 encryption refusal | `test_vault_erase_refuses_when_encryption_is_disabled` — same | 5 passed (mutant not re-run; see below) |
| D-15 enumeration filter | `test_enumerate_scopes_reports_only_present_valid_scopes` — same | 5 passed |
| D-13 same-root refusal | `test_vault_purge_refuses_a_vault_store_rooted_elsewhere` — `cargo test -p mem-bridge --test purge_vault` | 12 passed |
| D-13 no-store refusal | `test_vault_purge_refuses_a_present_scope_when_no_store_is_supplied` — same | 12 passed |
| D-13 rerun shape | `test_vault_purge_on_a_second_run_reports_zero_without_refusing` — same | 12 passed |
| D-14 rows only | `test_vault_purge_leaves_the_ciphertext_key_and_marker_on_disk` — same | 12 passed |
| D-15 derived + enumeration | `test_vault_purge_derives_the_scope_and_reports_a_present_scope_it_did_not_address` — same | 12 passed |
| D-15 override absent (pre-lock) | `test_vault_purge_refuses_an_override_that_does_not_resolve` — same | 12 passed |
| D-15 override key missing (pre-lock) | `test_vault_purge_refuses_an_override_with_no_key_material` — same | 12 passed |
| D-15 invalid override | `test_vault_purge_refuses_an_invalid_override_before_any_lock` — same | 12 passed |
| D-15 override adds | `test_vault_purge_erases_a_named_override_scope_in_addition_to_the_derived_one` — same | 12 passed |
| D-16 manual survives | `test_vault_purge_leaves_a_manual_row_behind` — same | 12 passed |
| leg order | `test_vault_leg_runs_after_the_episodic_leg` — same | 12 passed |
| D-16 exhaustive catalog | `test_purge_source_ref_erases_only_the_session_kind` — `cargo test -p mem-bridge --test vault_source_ref` | 2 passed |
| report surface | `test_purge_report_always_names_the_surviving_tier` — `cargo test -p mem-bridge --test purge_cli` | 39 passed |
| process line | `test_purge_session_process_exits_zero_and_reports_counts` — same | 39 passed |
| oracle enumeration + tri-state | `test_purge_does_not_touch_the_vault_directories` — same | 39 passed |
| CLI flag | `test_purge_vault_scope_flag_is_validated_before_any_store` — same | 39 passed |
| sweep line | `sweep::tests` — `cargo test -p mem-bridge --lib sweep::tests` | 1 passed |
| promotion call sites | `cargo test -p mem-bridge --test promotion_end_to_end` | 12 passed |
| AC 8 — the shipped commit's shape | `git show --name-only --pretty=format: 8c1ca36`, piped to `wc -l` and to the forbidden-prefix grep | 17 files, `0` matching `^Cargo\.`, `^web-ui/`, `^example/`, `^plugin/` (both measured) |
| D-18 rekey refusal | — | `testable: no` — W8c ships the lock, the rekey and the refusal as one change |

AC 8's two class-census pairs are **r4's 2026-12-08 measurement**, recorded in the acceptance criteria at filing;
this wave changes no `styles.css` and no `data-testid`, and does not re-derive them. What this wave re-derived is
the row above: `8c1ca36` touched 17 files and none of them matches `^Cargo\.|^web-ui/|^example/|^plugin/`.
(`~/.opencode-mem/` is outside the repository and untouched by a commit; no command can prove a negative about a
path no file names — stated, not claimed.)

The D-15 override refusals are asserted at library level as `PurgeError::Failed`; their exit-74 mapping is carried
by the pre-existing generic `test_purge_session_reports_a_store_failure_with_exit_74`
(`crates/mem-bridge/tests/purge_cli.rs:2141`), not by a vault-specific row.

Mutation evidence. Two rows have no committed test that can red on correct code, so their mutant is the
observation; one catalog mutant was re-run for completeness. Each was applied, run, and reverted
(`git diff --exit-code` after each):

- `MEASURED` — `crates/mem-vault/src/store.rs:424` `"DELETE FROM vault_entries WHERE source_ref = ?"` replaced by
  `"DELETE FROM vault_entries WHERE 0"` (bindings untouched): `vault_erase` went 3 passed / 2 failed
  (`test_vault_erase_reports_counts_and_a_zero_read_back`, `test_vault_erase_leaves_rows_of_another_source_ref`);
  the whole `purge_vault` binary went 5 passed / 7 failed (every test whose purge erases a session ref:
  `test_vault_purge_erases_the_session_ref` among them); the filtered command
  `cargo test -p mem-bridge --test purge_vault test_vault_purge_erases_the_session_ref` went 0 passed / 1 failed
  (11 filtered out). D-13's remainder refusal and the read-back both discriminate.
- `MEASURED` — `crates/mem-bridge/src/vault_source_ref.rs:47` `VaultSourceKind::Manual => None` replaced by
  `Some(vault_source_ref(VaultSourceKind::Manual, id))`: `vault_source_ref` went 1 passed / 1 failed
  (`test_purge_source_ref_erases_only_the_session_kind`).
- `MEASURED` — `src/main.rs:731` `if mem_bridge::purge::validate_vault_scopes(&args.vault_scopes).is_err()`
  replaced by `if false && …`: `purge_cli` went 37 passed / 2 failed
  (`test_purge_vault_scope_flag_is_validated_before_any_store` and its `verbatim` twin
  `test_purge_verbatim_scope_flag_is_validated_before_any_store`).
- `NOT RUN` — removing `VaultStore::ready`'s `EncryptionRequired` guard (`crates/mem-vault/src/store.rs:149`). That
  criterion rests on the committed green `test_vault_erase_refuses_when_encryption_is_disabled`; the mutant is
  inherited from r4's plan and is **not** claimed as run here.

Wave gate, `MEASURED` 2026-12-14 at `f5670e0`: `cargo test --workspace` → 371 suite results, 3024 passed,
0 failed, 36 ignored, exit 0; `cargo fmt --all --check` exit 0; both clippy gates exit 0. Baseline log:
`.tmp/progress/20261214-0655-issue181-closeout-r1.workspace-baseline.log`.

What remains open, stated rather than claimed:

- **W8c**: the per-scope lock in `{storage_root}/vault-keys/` and the rekey, plus `recover_rekey` and the purge's
  refusal of a live rekey, key-generation destruction, and therefore what `Yes` is worth. The `PurgeError::Busy`
  variant, exit 75 and `purge.busy` **already ship** for the in-process gate and the cross-process operation lock
  (`crates/mem-bridge/src/purge.rs:504`, `:513`, `:517`, mapped to exit 75 at `:866-876`; tests at
  `crates/mem-bridge/tests/purge_cli.rs:847`, `:1272`, `:2167`); W8c adds the per-scope refusal on top. Until W8c
  a feeder `put` landing after D-13's read-back can resurrect a ref — D-18's named residual.
- **ADR-0012 D-14 residuals**: encrypted page images and the WAL may retain ciphertext until the engine
  checkpoints; a key holder can recover them until W8c destroys a key generation. Logical deletion only; no
  `VACUUM`, no `secure_delete`, no physical-erasure claim.
- **ADR-0012 D-9's no-deployment rule** is not satisfied by W8b alone (W8c has not landed). Whether to deploy is
  the owner's call; this entry records the state and does not rule on it.
- **Not fixed here:** `crates/mem-bridge/src/purge.rs:402-403`'s doc comment still names the observer label
  `"vault"` while the report key is `verbatim`. Documentation drift found by this close-out; fixing it is a
  code-comment change, and this wave changes no code. It needs its own entry.

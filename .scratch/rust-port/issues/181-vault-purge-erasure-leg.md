# 181 — the vault tier has no purge erasure path (ADR-0012 D-11, D-13 … D-16)

Status: **ready-for-agent** — W8b of the vault waves. Design authority is `docs/adr/0012-vault-key-custody.md`
(W8 amendment, D-11 and D-13 … D-16). D-18's shared lock is W8c and is explicitly out of scope here.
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
equivalent to the above. Neither holds today: `git grep -n 'D-13' docs/adr/0012-vault-key-custody.md` is the only
statement of the obligation, and `crates/mem-vault/src/store.rs` has no `erase`.

## Evidence

- `docs/adr/0012-vault-key-custody.md:16-19`, `:431-467` (D-11), `:488-630` (D-13…D-16), `:665-714` (D-18 waves).
- `docs/adr/0019-erasure-posture.md:257-274` (D-19-9), `:345` (A10 inventory row), `:371` (B11).
- `crates/mem-bridge/src/purge.rs:1-59`, `:114-199`, `:238-353`, `:464-495`; `crates/mem-bridge/src/sweep.rs:20-24`.
- `crates/mem-vault/src/store.rs:7-9`, `:113-210`; `crates/mem-vault/src/lib.rs:44-52`;
  `crates/mem-vault/CONTEXT.md:95-104`.
- `crates/mem-bridge/src/vault_source_ref.rs:1-30`; `crates/mem-bridge/src/vault_feeder.rs:62-71`, `:167-173`.
- Issue 173 (`173-purge-report-does-not-name-the-vault-tier.md`) is what made the tier visible; this issue is the
  leg that makes its answer establishable.

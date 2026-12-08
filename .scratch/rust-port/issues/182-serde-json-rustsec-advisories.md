# 182 — `cargo audit` red on `serde_json 1.0.154` (RUSTSEC-2026-0649, RUSTSEC-2026-0650)

Status: **needs-triage** — found during the W8b (vault purge leg) review, 2026-12-08. Not
introduced by that wave: its diff touches no `Cargo.toml`/`Cargo.lock` (MEASURED,
`git status --porcelain`), so the gate was already red at `436585f`.
Filed: 2026-12-08 by the W8b review (`crates/mem-bridge` purge leg); recorded separately because a
lockfile bump is a different change from a purge-erasure leg.

## The defect

`cargo audit` runs from the repo root and exits 1. Two advisories are open against the single
locked `serde_json`:

```
RUSTSEC-2026-0649   serde_json 1.0.154   patched: >=1.0.157
RUSTSEC-2026-0650   serde_json 1.0.154   patched: >=1.0.157   (upstream serde-rs/json issue 1383)
```

`.cargo/audit.toml` accepts neither ID — its list holds only `RUSTSEC-2025-0057`,
`RUSTSEC-2024-0436`, `RUSTSEC-2026-0253`, `RUSTSEC-2026-0543` and later entries. So the standing
audit gate stays red until the lock moves.

## The fix

A `Cargo.lock` bump of `serde_json` to `>= 1.0.157`, i.e. `cargo update -p serde_json`. No tracked
`Cargo.toml` declares `serde_json` directly — it is a transitive dependency, so the bump should be
lockfile-only unless a workspace dependency pins it (check `[workspace.dependencies]` first). Run
`cargo audit` afterwards and require exit 0 without adding a deferral to `.cargo/audit.toml`; a
deferral is only honest if the advisory is not actually reachable, and these are patched upstream.

## Why it is not folded into W8b

W8b's blueprint declares "no new crate or dependency, no `Cargo.toml` change". Mixing a lockfile
bump into a purge-erasure leg makes both diffs harder to review and hides an audit regression inside
a feature commit — the audit red must not travel as a side effect of a feature wave, or the next
reader assumes the wave caused it.

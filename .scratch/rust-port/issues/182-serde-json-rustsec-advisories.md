# 182 — `cargo audit` red on `serde_json 1.0.154` (RUSTSEC-2026-0649, -0650, -0659)

Status: **done** — fixed 2026-12-08 by `cargo update -p serde_json`: `1.0.154 -> 1.0.157`,
lockfile-only (`Cargo.lock` two lines, one package, checksum `debc07d7…67eb9cc`), no
`Cargo.toml` or `.cargo/audit.toml` change. `cargo audit` exit 1 -> 0 with a live scan
(1628 advisories, 495 crates); the config-less probe still lists the four legitimate
deferrals and none of the three IDs; `cargo test --workspace` 2972 passed / 0 failed,
`plugin` 301 passed. Blueprint `20261208-1009-serde-json-audit-bump-r1`. Found during the
W8b (vault purge leg) review, 2026-12-08. Not
introduced by that wave: its diff touches no `Cargo.toml`/`Cargo.lock` (MEASURED,
`git status --porcelain`), so the gate was already red at `436585f`.
Filed: 2026-12-08 by the W8b review (`crates/mem-bridge` purge leg); recorded separately because a
lockfile bump is a different change from a purge-erasure leg.

## The defect

`cargo audit` runs from the repo root and exits 1. Three advisories are open against the single
locked `serde_json`:

```
RUSTSEC-2026-0649   serde_json 1.0.154   patched: >=1.0.157   RawValue-from-Map skips validation
RUSTSEC-2026-0650   serde_json 1.0.154   patched: >=1.0.157   Value-from-untrusted overflows stack (upstream serde-rs/json issue 1383)
RUSTSEC-2026-0659   serde_json 1.0.154   patched: >=1.0.156   bool map-key error message non-UTF-8 (UB)
```

`.cargo/audit.toml` accepts neither ID — its list holds only `RUSTSEC-2025-0057`,
`RUSTSEC-2024-0436`, `RUSTSEC-2026-0253`, `RUSTSEC-2026-0543` and later entries. So the standing
audit gate stays red until the lock moves.

## The fix

A `Cargo.lock` bump of `serde_json` to `>= 1.0.157`, i.e. `cargo update -p serde_json`. The
workspace dependency requirement needs no edit: `serde_json = "1"` is declared at `Cargo.toml:39`
inside `[workspace.dependencies]` (earlier revision of this issue said no `Cargo.toml` declared it —
wrong; `"1"` already admits `1.0.157`, so the bump is lockfile-only and a `=` pin would be a
supply-chain regression). Run
`cargo audit` afterwards and require exit 0 without adding a deferral to `.cargo/audit.toml`; a
deferral is only honest if the advisory is not actually reachable, and these are patched upstream.

## Why it is not folded into W8b

W8b's blueprint declares "no new crate or dependency, no `Cargo.toml` change". Mixing a lockfile
bump into a purge-erasure leg makes both diffs harder to review and hides an audit regression inside
a feature commit — the audit red must not travel as a side effect of a feature wave, or the next
reader assumes the wave caused it.

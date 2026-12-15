# 195 — ADR-0019 still carries four stale pointer clusters after the 193/194 waves

Status: done — 2026-12-15 — four pointer clusters fixed; Context restated, decisions untouched; see ## Wave record
Filed: 2026-12-15, out of issue 194's `## Found, not changed` (commit `f357f84`), which retired the two
`mem-vault/src/lib.rs:46` citations and recorded these four without fixing them.

## The defect

`docs/adr/0019-erasure-posture.md` cites four things that have moved or vanished since it was written
(2026-10-29). Every row below is MEASURED on the tree at `f357f84`:

| 0019 site | cites | what is there now |
|---|---|---|
| `:6`, `:149` | `.scratch/rust-port/issues/43-database-base-hardening.md:111-114` — the routed "separate status endpoint" default | `:111-114` is a decision table (rows 1–4). The bullet **"Delete-surface shape: a separate status endpoint"** is at `:169`. |
| `:19` (+`:116`) | `purge.rs:114-117` / `:116` — `NOT_ERASED: [NotErasedTier; 1]`, reason "no per-session provenance; Phase 4" | `NOT_ERASED: [NotErasedTier; 3]` at `crates/mem-bridge/src/purge.rs:281-295` (tiers `memories-shard`, `milestones-recap`, `mem-verbatim`). The "Phase 4" reason string is gone. |
| `:22`, `:161` | `purge.rs:99` — `EpisodicPurgeReport.milestones` | `EpisodicPurgeReport` is at `crates/mem-episodic/src/purge.rs:100`; it has **no** `milestones` field. The field is `milestones_scrubbed: u64` at `:113`. |
| `:32` | `43-…:170-195` — "the owner ruled five questions on 2026-10-29" | `:170-195` is the guard-retirement and non-Linux-liveness bullets. The five ADR-0019 rulings are at `:228-249`, under `**ADR-0019 text — five rulings (write it after W3):**`. |

Two of the four are more than a dead line number: `:22`/`:161` name a field that no longer exists, and
`:32` points at the wrong section entirely.

## Shape guidance, not a ruling

- `:6` is the header block (`Supersedes:`); `:19` and `:32` sit in `## Context`. In-place pointer
  correction in Context and Grounds has precedent here (`b36920e`, `f1006f6`).
- `:149` sits inside a decision paragraph and `:161` under D-19-9. In-place editing of a decision
  record is barred (issue 194's owner ruling, and the 181 note pattern); those two may need a dated
  note or a bracketed clause instead.
- Whether `:22`/`:161`'s vanished field is fixed as a pointer or restated as history is the planner's
  call; the claim "`EpisodicPurgeReport.milestones`" is false at HEAD either way.

## Out of scope

- `docs/evidence/…/feature-gap-audit-20261126/FINDINGS.md:190` cites the same dead `lib.rs` range that
  193/194 addressed. Audit artifacts are frozen as filed — do not touch.
- `docs/adr/0012-vault-key-custody.md` — untouched.
- `.scratch/rust-port/issues/43-database-base-hardening.md` — the target being cited, not edited.

## Constraints

- ADR-0019 only, one commit; no code, no tests changed.
- Derive every numeral last, on the final tree: this ADR is the file being edited and cited. Waves 181
  and 193 each shipped a pre-edit numeral here; issue 194's gate lost two rounds to pre-edit counts.
- An accuracy gate, not a bounds check: each cited `path:line` must carry the named thing.

## Gate

For each of the four clusters: `sed -n '<N>p' <file>` carries the named symbol or text; every line
number cited in the amended ADR is post-edit; and `grep -c` for each fixed site's old literal is 0
unless governed by a dated note.

## Wave record

Closed 2026-12-15 by blueprint `20261215-0808-issue195-adr0019-sweep-r1` (sha256 `87c441dd612e`). Four
clusters: `:6`, `:19-22` (restated as W6 history) and `:32-38` corrected in place; decision text
untouched — D-19-2 (`:149`) and D-19-3 (`:161`) byte-identical to `f357f84` (`e758e3fd3857`,
`6dd9870a52ec`) and governed by the new `2026-12-15 (issue 195)` dated note under D-19-9. The
blueprint's gate is RED=19 against `f357f84`, RED=0 on the final tree. Corrections to the filed table:
`NOT_ERASED` spans `crates/mem-bridge/src/purge.rs:281-297` (not `:281-295`); `43-database-base-hardening.md:111-114`
is the separator plus rows 1–3, not rows 1–4; `:161` is in D-19-3, not D-19-9. Found, not changed:
ADR-0019:117, :158, :238, :421 and :433 still name `milestones_rewritten` or the planned H6 rewrite
(no code field exists); ADR-0019:457 keeps its instruction.

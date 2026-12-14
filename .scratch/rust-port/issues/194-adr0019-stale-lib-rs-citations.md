# 194 — ADR-0019 still cites a deleted crate-doc claim at `:21` and `:264`

Status: done — 2026-12-14 — both citations retired by a dated note plus one bracketed clause; see ## Wave record
Filed: 2026-12-14 after the issue-193 wave (`47ba617`) rebased three pointers in this same ADR and
deliberately left these two, because `:264` sits in a decision's Rejected paragraph where in-place
editing is barred.

## The defect

`docs/adr/0019-erasure-posture.md` cites `mem-vault/src/lib.rs:46` as the support for a claim the
crate doc no longer makes. `lib.rs:46` at HEAD reads:

```rust
//! this tier explicitly, and since W8b it answers `erased: "No"`. `Yes` is not
```

The phrase the ADR attributes to it — "is **no longer** complete or true" — no longer exists anywhere
in `lib.rs`. Its surviving occurrence is `docs/adr/0012-vault-key-custody.md:483`.

Two sites, of different kinds:

| site | section | text | why it survived 193 |
|---|---|---|---|
| `:21` | Context | "so a purge report cannot name the vault even when the purged session marked content for it (`mem-vault/src/lib.rs:46`)" | Context is the world as filed; the pointer is dead but the sentence is history |
| `:264-265` | D-19-9's **Rejected** paragraph | "leaving the vault out (`mem-vault/src/lib.rs:46` says the report is "no longer complete or true" without it)" | in-place editing of a decision record is barred; needs a dated note |

`:21` is now false on its face as well as mis-cited: the purge report *does* name the tier, as
`mem-verbatim` answering `No`.

## Owner ruling (2026-12-14)

**Dated note plus one bracketed clause — do not rewrite either decision text.**

1. Leave the D-19-9 decision paragraph, its Rejected paragraph, and the Context section byte-identical.
2. Append one note, `**2026-12-14 (issue 193):**`, after the existing `2026-12-14 (issue 181)` note,
   naming both sites: `:21` and `:264`. State that the crate doc was rewritten by the W8b/verbatim work,
   that the quoted phrase survives at ADR-0012 `:483`, and that the crate now asserts the stronger
   posture (`erased: "No"`, `Yes` unreachable until W8c).
3. Add a bracketed supersession clause at the `:264` citation only, in the form the Security
   instruction already uses (`(Retired 2026-12-14 …)`), so the Rejected paragraph stops reading as a
   present-tense argument against the crate's own documentation.
4. `:21` gets the note entry and **no** in-place edit.
5. Re-point the quotation to `docs/adr/0012-vault-key-custody.md:483` where the phrase still lives, or
   state that it is quoted from the ADR rather than from the crate. Do not leave it attributed to
   `lib.rs`.

## Constraints

- ADR-0019 only. Do not touch ADR-0012.
- `feature-gap-audit-20261126/FINDINGS.md:190` cites the same dead range; audit artifacts are frozen
  as filed — out of scope, and say so if it comes up.
- Derive every cited numeral last, on the final tree: this ADR is the file being edited, so a pointer
  written before the edit is a pointer written wrong. The 181 and 193 waves each shipped that defect.
- Green at close: `cargo fmt --all --check`, both clippy gates, `cargo test --workspace`
  (371 suites / 3024 passed / 0 failed / 36 ignored).

## Gate

An accuracy gate, not a bounds check: for each cited `path:line`, the cited line must carry the named
thing. Expected shape: the two `lib.rs:46` citations are re-pointed or explicitly labelled history, so
a grep for `lib.rs:46` in ADR-0019 returns either zero or only occurrences governed by the note, and
the note itself is found by `grep -c '^\*\*2026-12-14 (issue 193):\*\*'` = 1.

## Wave record

Closed 2026-12-14 by blueprint `20261214-1226-issue194-adr0019-note-r4` (sha256 `c73b1ea02594`). One dated
note after the 181 note plus one bracketed retirement clause at the `:264` citation; the Context section
(`:11-39`) and the D-19-9 decision paragraph (`:257-261`) hash byte-identical to `47ba617`, and the Rejected
paragraph equals `47ba617`'s once the bracket is removed. The blueprint carries the 19-row gate: 11 rows
RED against `47ba617`, 0 on the final tree. Found, not changed: `docs/evidence/feature-gap-audit-20261126/FINDINGS.md:190`
(frozen as filed), the Context pointers `purge.rs:114-117`/`:116` (now `:281+`, three tiers), and
`Supersedes:`'s `43-database-base-hardening.md:111-114` (now `:169`).

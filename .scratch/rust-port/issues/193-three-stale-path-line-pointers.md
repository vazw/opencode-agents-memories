# 193 — three stale `path:line` pointers predate the 181 close-out

Status: done — 2026-12-14 — pointers rebased; the accuracy gate is 3 red -> 0 red on its eight original rows and 5 red -> 0 red with the two sentence-level rows added in rework (see ## Comments)
Filed: 2026-12-14 from the 181 close-out wave (`20261214-0806-issue181-closeout-r5`, review-2), which
found them while re-deriving its own eight pointers and deferred them: fixing them would have reddened
that wave's four-file boundary gates.

## The defect

Each citation below points at a line that no longer holds the thing it names. All three are
**pre-existing** — none was introduced by the 181 wave — and all three are the same class as the eight
the 181 wave itself had to correct: a pointer written against a tree, then left behind when the target
moved.

| citation | says | actual locus at HEAD | correct pointer |
|---|---|---|---|
| `crates/mem-vault/src/lib.rs:36` | ADR-0012 D-9 heading | `docs/adr/0012-vault-key-custody.md:404` is `### D-9 — Rotation API ownership…`; `:388` is elsewhere | `:404` |
| `docs/adr/0019-erasure-posture.md:87` | ADR-0012 D-14 | `docs/adr/0012-vault-key-custody.md:553` is `### D-14 — "Erased" means logical deletion…`; `:525-560` spans past the decision | `:553` |
| `docs/adr/0019-erasure-posture.md:89` | `mem-vault/src/lib.rs:46` quotes `"is **no longer** complete or true"` | `:46` is now `//! this tier explicitly, and since W8b it answers \`erased: "No"\`. \`Yes\` is not`; the quoted phrase no longer exists in `lib.rs` at all — its nearest survivor is `docs/adr/0012-vault-key-custody.md:483` | re-point at `:483`, or drop the quotation and state the fact |

Row 3 is not a shifted pointer but a **vanished quotation**: the crate doc was rewritten by the W8b/verbatim
work, so no line number can repair it. Pick one: cite `docs/adr/0012-vault-key-custody.md:483`, which does
carry the phrase, or restate the claim in `0019`'s own words and delete the quotation mark.

## Why it matters

`docs/adr/0019-erasure-posture.md` is the erasure-posture ADR. A reader following `:89` lands on a line
that says the opposite of what the citation promises, and `:46` of the crate doc now asserts the **stronger**
claim (`erased: "No"`, `Yes` unreachable) — so the stale quote understates the current posture.

## Gate

Every row's corrected pointer must satisfy the same accuracy check the 181 wave adopted: for each cited
numeral `N`, `sed -n "${N}p" <file>` must carry the named symbol (`### D-9`, `### D-14`, or the quoted
phrase). Pre-fix that gate is 3 red; post-fix 0 red. A bounds-only sweep cannot catch row 3 — the line
exists, it is merely the wrong content — so do not substitute one.

## Out of scope

The 181 wave's own eight pointers were corrected in `9d578a5`. Anything under `example/` is reference-only.

## Comments

### 2026-12-14 — closed by `docs(issue-193): rebase three stale path:line pointers`

Pre-fix the original eight-row composite accuracy gate at `99fa695` (`RED=3`, rows 1/3/5 failing):

```
FAIL crates/mem-vault/src/lib.rs:36 missing [vault-key-custody.md:404] -> [//!   heading, `docs/adr/0012-vault-key-custody.md:388`); this crate ships no]
PASS docs/adr/0012-vault-key-custody.md:404 ~ ### D-9 — Rotation API ownership
FAIL docs/adr/0019-erasure-posture.md:87 missing [0012-vault-key-custody.md:553] -> [`docs/adr/0012-vault-key-custody.md:525-560`). A row delete there removes ciphertext; that is not the]
PASS docs/adr/0012-vault-key-custody.md:553 ~ ### D-14 — "Erased" means logical deletion
FAIL docs/adr/0019-erasure-posture.md:89 missing [mem-vault/src/lib.rs:45-53] -> [purge report "is **no longer** complete or true" (`mem-vault/src/lib.rs:46`).]
PASS crates/mem-vault/src/lib.rs:45-53 ~ W8c ships key destruction
PASS crates/mem-vault/src/lib.rs:45 ~ `not_erased` names
PASS crates/mem-vault/src/lib.rs:46 ~ erased: "No"
RED=3
```

Post-fix, re-derived on the final tree: the original eight rows `PASS`, `RED=0`; with the two sentence-level rows added in rework (and the three citation rows boundary-anchored), ten rows `PASS`, `RED=0`.

Three corrected pointers:

1. `crates/mem-vault/src/lib.rs:36` — `docs/adr/0012-vault-key-custody.md:388` -> `:404`. `:404` is `### D-9 — Rotation API ownership: rekey ships in W8c, after the purge leg in W8b`; `:388` no longer heads D-9. In-place token fix, not a dated note: the line is a rustdoc bullet, not ADR normative text.
2. `docs/adr/0019-erasure-posture.md:87` — `docs/adr/0012-vault-key-custody.md:525-560` -> `:553`. The old range started inside D-13's read-back paragraph (`:524-528`) at `:525` — 28 lines before the D-14 heading at `:553` — and ended at `:560`, the opening line of D-14's first numbered residual; `:553` is the D-14 heading. `:87` is inside Grounds G5, above `## Decisions` (`:133`), so this is a citation fix, not a rewrite of a decision.
3. `docs/adr/0019-erasure-posture.md:88-89` — restated, not re-pointed. The quotation `"is **no longer** complete or true"` no longer exists in `lib.rs`; the stem `and the crate says so itself` forbids citing another ADR; and `docs/adr/0012-vault-key-custody.md:483` alone does not carry the phrase (it wraps `:482-483`) and speaks in the pre-W8b tense. New text:

```
same operation as a plaintext scrub, and the crate says so itself: the purge report answers
`erased: "No"` for this tier until W8c destroys a key generation (`mem-vault/src/lib.rs:45-53`).
```

Why the range is `:45-53` and not `:45-47`: the sentence keeps its W8c horizon, and `:45-47` carries `W8c` **0** times while `:45-53` carries it **2** (`sed -n '45,47p' … | grep -c W8c` = `0`; `sed -n '45,53p' … | grep -c W8c` = `2`). `:45-53` is exactly the `# Purge` paragraph — `:44` and `:54` are bare `//!` lines, `:55` opens `# Identity drift` — so the cite runs first content line to last sentence, and every clause maps: `purge.completed`'s `not_erased` `:45-46`; `for this tier` and `erased: "No"` `:46`; `Yes` not reachable `:46-47`; `until W8c destroys a key generation` literal at `:49-50`, its horizon restated at `:52-53`. Under-covering is this issue's defect class; covering to a structural boundary adds only supporting prose.

Left alone deliberately (same class, outside this issue's three citations):

- `docs/adr/0019-erasure-posture.md:21` — the same `mem-vault/src/lib.rs:46` citation inside `## Context`, a dated record of the W6 state.
- `docs/adr/0019-erasure-posture.md:264-265` — the same citation inside D-19-9's **Rejected** paragraph; a repair there edits a decision's rationale and needs an owner ruling on a dated note.
- `docs/evidence/feature-gap-audit-20261126/FINDINGS.md:190` — cites `crates/mem-vault/src/lib.rs:45-47` for the pre-W8b quotation; a dated audit record, not navigation.

Wave diff (`git diff --numstat`): `1	1	crates/mem-vault/src/lib.rs`, `3	3	docs/adr/0019-erasure-posture.md`, plus this issue file. Three paths, no line shift — the ADR-0019 hunk starts at `-87`, above `## Decisions`, and `docs/adr/0012-vault-key-custody.md` is untouched.

Suite: `cargo test --workspace` -> 371 suites / 3024 passed / 0 failed / 36 ignored, matching the pre-edit record. `cargo fmt --all --check` exit 0; both clippy gates exit 0. Note: the first pre-edit workspace run at `99fa695` reported one failure in `mem-skills --test skills_manager` (`skills_manager_reopens_after_close_connection_without_reset`); it ran before any edit, its panic text was not captured so the cause is unmeasured; it did not recur — that binary passes 18/18 in isolation and three later full-workspace runs are green. Unrelated to this docs-only change; recorded, not fixed.

### 2026-12-14 — rework (review-1)

Review 1 rejected `6d611c1` on two blockers: the `:65` positional claim was false, and the composite gate had no row reading the site-3 sentence's own claim — deleting `until W8c destroys a key generation` while keeping the `:45-53` cite left the gate `RED=0`.

The gate now carries ten rows: the original eight plus `span docs/adr/0019-erasure-posture.md 88 89 'until W8c destroys a key generation'` and `span … 88 89 'erased: "No"'`. The three citation rows are boundary-anchored (`([^0-9]|$)`), so appending a digit (`:4040`, `:5533`) no longer passes a numeric-prefix substring test.

Pre-fix, ten rows at `99fa695` (`RED=5`, rows 1/3/5 failing plus the two sentence-level rows):

```
FAIL crates/mem-vault/src/lib.rs:36 no boundary match [vault-key-custody\.md:404([^0-9]|$)] -> [//!   heading, `docs/adr/0012-vault-key-custody.md:388`); this crate ships no]
PASS docs/adr/0012-vault-key-custody.md:404 ~ ### D-9 — Rotation API ownership
FAIL docs/adr/0019-erasure-posture.md:87 no boundary match [0012-vault-key-custody\.md:553([^0-9]|$)] -> [`docs/adr/0012-vault-key-custody.md:525-560`). A row delete there removes ciphertext; that is not the]
PASS docs/adr/0012-vault-key-custody.md:553 ~ ### D-14 — "Erased" means logical deletion
FAIL docs/adr/0019-erasure-posture.md:89 no boundary match [mem-vault/src/lib\.rs:45-53([^0-9]|$)] -> [purge report "is **no longer** complete or true" (`mem-vault/src/lib.rs:46`).]
PASS crates/mem-vault/src/lib.rs:45-53 ~ W8c ships key destruction
PASS crates/mem-vault/src/lib.rs:45 ~ `not_erased` names
PASS crates/mem-vault/src/lib.rs:46 ~ erased: "No"
FAIL docs/adr/0019-erasure-posture.md:88-89 missing [until W8c destroys a key generation]
FAIL docs/adr/0019-erasure-posture.md:88-89 missing [erased: "No"]
RED=5
```

Post-fix, final tree (ten rows `PASS`, `RED=0`):

```
PASS crates/mem-vault/src/lib.rs:36 ~E vault-key-custody\.md:404([^0-9]|$)
PASS docs/adr/0012-vault-key-custody.md:404 ~ ### D-9 — Rotation API ownership
PASS docs/adr/0019-erasure-posture.md:87 ~E 0012-vault-key-custody\.md:553([^0-9]|$)
PASS docs/adr/0012-vault-key-custody.md:553 ~ ### D-14 — "Erased" means logical deletion
PASS docs/adr/0019-erasure-posture.md:89 ~E mem-vault/src/lib\.rs:45-53([^0-9]|$)
PASS crates/mem-vault/src/lib.rs:45-53 ~ W8c ships key destruction
PASS crates/mem-vault/src/lib.rs:45 ~ `not_erased` names
PASS crates/mem-vault/src/lib.rs:46 ~ erased: "No"
PASS docs/adr/0019-erasure-posture.md:88-89 ~ until W8c destroys a key generation
PASS docs/adr/0019-erasure-posture.md:88-89 ~ erased: "No"
RED=0
```

Mutation census, scratch copies only:

- M1 `lib.rs:36` `:404` -> `:388`: `RED=1`, row 1.
- M2 `0019:87` `:553` -> `:525-560`: `RED=1`, row 3.
- S1 `:404` -> `:4040`: `RED=1`, row 1.
- S2 `:553` -> `:5533`: `RED=1`, row 3.
- M3 drop the temporal clause, keep the cite: `RED=1`, the first sentence-level row only.
- M4 `erased: "No"` -> `erased: "Yes"`: `RED=1`, the second sentence-level row only.
- M6 cite `:30-34`: `RED=1`, row 5.
- M5 append `` `Yes` is reachable today `` after the sentence: `RED=0` — accepted; arbitrary appended prose is not observable by a literal row.
- RA reflow the whole clause onto `:88`, cite left on `:89`: `RED=0`.
- RD split the literal across `:88`/`:89`: `RED=1` — the row's documented ceiling, not a false red.

Corrected `:65` derivation: `sed -n '523p'` and `sed -n '529p'` of `docs/adr/0012-vault-key-custody.md` are blank, so D-13's read-back paragraph is `:524-528` and `:525` is its second line; `553 - 525 = 28`; `:560` is `1. **Logical only.**`, D-14's first numbered residual.

The flake, repeated here so both records carry one wording:

Note: the first pre-edit workspace run at `99fa695` reported one failure in `mem-skills --test skills_manager` (`skills_manager_reopens_after_close_connection_without_reset`); it ran before any edit, its panic text was not captured so the cause is unmeasured; it did not recur — that binary passes 18/18 in isolation and three later full-workspace runs are green. Unrelated to this docs-only change; recorded, not fixed.

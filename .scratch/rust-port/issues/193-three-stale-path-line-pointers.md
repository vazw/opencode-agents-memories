# 193 — three stale `path:line` pointers predate the 181 close-out

Status: ready-for-agent — docs-only; three citations, no code.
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

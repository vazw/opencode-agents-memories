# 186 — Is a tier-1 capture summary a user-owned memory or derived session data?

Status: done — 2026-12-10 — closed by an owner ruling, no code: capture summaries are derived session data, so arm A is rejected; outcome record `## Comments` below; the erasure gap this leaves is scoped in issue 188.
Filed: 2026-12-09 by the write-through closure wave (blueprint `20261209-1020-writethrough-closure-r2`) from the
A/B measurement `.tmp/progress/measure-writethrough-ab.md` at HEAD `27437ec` — measured, not inferred.

## The question

> Is a tier-1 capture summary a user-owned memory or derived session data?
**Answered 2026-12-10 by an owner ruling — derived session data; see `## Ruling` below.**

A capture writes a summary row into the `memories` index with `type = "conversation"` and no
`metadata.markdownRelPath`. Two readings are defensible, and they point at opposite arms:

- **User-owned.** The row is reachable through the `mem-web` memory routes, so it is a memory a user can
  read, edit and delete; a folder that cannot rebuild it is not the source of truth it claims to be. This
  reading makes today's arm B unprincipled and means arm A — a note per capture at
  `captures/<row_id>.md` — must ship.
- **Derived session data.** The summary is regenerable from the session, not something the user owns or
  curates; the folder's authority is scoped to the rows that carry `metadata.markdownRelPath`. This
  reading makes arm B honest, and the scoping clause in ADR-0039 (`docs/adr/0039-markdown-memory-backend.md`,
  Positive consequences) states exactly that.

The measurement prices both arms' behaviour; it does not say which reading the product intends. That is
an owner ruling.

## Ruling

The owner settled the question on 2026-12-10. Three rulings, in the owner's terms:

1. **A capture summary is derived session data.** Its `markdownRelPath`-scoped reading is correct: the
   Markdown folder's authority covers only the rows that carry `metadata.markdownRelPath`, and a
   database-only capture row is not one of them.
2. **The erasure disclosure stands, with no code now.** The `memories-shard` tier-1 residue is already
   disclosed as `not_erased` in every `purge.completed`; no implementation is added by this wave.
3. **The gap that leaves is issue 188.** A capture row derived from a purged session that stays
   retrievable is scoped and costed in `.scratch/rust-port/issues/188-capture-summary-erasure-gap.md`.

Arm A is **rejected, not deferred**. On `delete → reconcile` arm A returns the deleted row —
`3→2→3` with `upserted=1` (`.tmp/progress/measure-writethrough-ab.md` §2
`### Leg 3 — delete → reconcile`, `:38-42`, at HEAD `27437ec`) — so a note per capture turns the folder
into a partial index that re-materialises what the user deleted. The folder is a partial index of the
notes it owns, not a mirror of every row, and "delete must stick" is the decisive reason: a note per
capture would resurrect a deleted memory, whereas arm B leaves it deleted (`3→2→2`). The rejected thing
is arm A, recorded here so a future reader cannot re-propose it as merely deferred.

Issue 188 was spawned from this ruling to price the erasure leg.

## Measured

Run at HEAD `27437ec`. Source of every number below: `.tmp/progress/measure-writethrough-ab.md` §1–§3,
log `.tmp/progress/abproto-wt-184.log`. Fixture: `N = 3` captures, ids `capture-0..2`, session ids
`sess-0..2`, `memory_type = "conversation"`, `tags = ["probe","capture"]`, `prompt_id = None`. Arm A is
simulated at exactly one seam: after the real `write_capture_summary` row lands, the harness renders and
writes the proposed note, then re-stamps `markdownRelPath` + `markdownContentHash` through the real
`ProductionFacts::insert_memory`. Everything downstream — `parse_note`, the walker, the reconciler, the
store, the vector insert — is production code.

| Leg | Arm A (a note per capture) | Arm B (status quo) |
|---|---|---|
| rebuild on a fresh root | **3 of 3** | **0 of 3** |
| fidelity | `id` + `content` equal; `type` → `"note"`, the `tags` **column**, `sessionID`, `project_*`, `user_*` lost | n/a (0 rows) |
| delete, then reconcile | **3→2→3**, `upserted=1` — the deleted row returns | **3→2→2** — it stays deleted |
| marker in the notes folder | 1 hit at `captures/auto-capture-…md` | 0 hits |
| marker in storage | 1 hit — arm A's own `memories` shard `-wal` | 1 hit — arm B's own `memories` shard `-wal`, a different file from arm A's |
| first pass | 0 upserts, 0 embeds (12→12) | n/a (A-only leg) |

- **Fidelity is `id` + `content` only.** The rebuilt `tags` vector is `None` by construction —
  `insert_note` passes `None` (`crates/mem-portability/src/markdown.rs:683`) — but that is `READ`, not
  measured: the harness's constant `FakeEmbedder` returns the same vector for every input, so a vector
  comparison would green for the wrong reason.
- **The storage hit is the already-declared residue**, not a new finding: it is the `memories-shard`
  `NotErasedTier` at `crates/mem-bridge/src/purge.rs:231-236` (ciphertext pages and WAL survive by
  decision). Reported once per arm; it does not distinguish them.

**Not measured by this run** (stated so a reader cannot infer it):

- **Crate-edge cost** — `mem-bridge` may not depend on `mem-portability` (`docs/adr/0001-workspace-crate-decomposition.md`,
  enforced by `tests/workspace_deps.rs`); the cheapest legal wiring was `READ`, never priced.
- **Implementation effort** — the run prices an abstracted seam's behaviour, not a diff. The write
  surfaces and their test call sites were not touched.
- **Vector fidelity** — `NOT MEASURED` by design of the constant `FakeEmbedder`. The production tags-line
  difference (`crates/mem-bridge/src/capture.rs:361-366`: the original embeds `summary + "\nTags: …"`,
  the rebuild would embed the note body only) is a `READ` prediction, not an observation.
- **Erasure-policy completeness** — the `delete_erasure` report (`crates/mem-web/src/api/prompts.rs:111-118`)
  and the `PUT`-revert behaviour were not exercised. This run measured one delete path, not the erasure
  contract.

## What arm A would require

A note at `captures/<row_id>.md` carrying frontmatter `id: <row_id>` and a hash stamp, plus a policy over
every mutating path that can touch a memory row. At minimum:

- The four row routes in `crates/mem-web/src/api/memories.rs`: `delete_memory` at `memories.rs:629`,
  `bulk_delete_memories` at `memories.rs:669`, `update_memory` at `memories.rs:697` and
  `delete_memory_by_id` at `memories.rs:836`.
- The prompt cascade, which calls the last of them at `crates/mem-web/src/api/prompts.rs:195-198`.
- Exact dedupe — `ShardDedupStore::delete` (`crates/mem-web/src/api/deduplication/store.rs:104-111`),
  served by `POST /api/deduplicate` (`crates/mem-web/src/api/maintenance.rs:257-266`, the port wired at
  `src/main.rs:192-198` and `src/main.rs:295`).
- The retention sweep — `ShardManager::run_retention_sweep` (`crates/mem-store/src/shard_manager.rs:1692`,
  delete at `shard_manager.rs:1775`), served by `POST /api/cleanup` and the capture-triggered tick.
- Pin/unpin (`crates/mem-web/src/api/memories.rs:775-805`), whose pin is lost the next time the note
  changes because `build_row` re-derives `is_pinned: None`.

That is phase-3-sized work, not a phase-2 item. A reader must not infer the estimate is four — the four
routes are a floor, and the list above already exceeds it.

## What arm B asserts

Capture summaries are not folder-owned. Rebuildability is scoped to the rows that carry
`metadata.markdownRelPath`, so a database-only capture row is invisible to a folder rebuild by
construction. The only filesystem residue this run observed for a deleted summary was in the shard WAL —
the declared `memories-shard` residue, not a note.

## Reproducer

Commit `27437ec`; detached worktree at `<repo>/.tmp/scratch/abproto-wt-184`
(`git worktree add --detach .tmp/scratch/abproto-wt-184 27437ec`). Harness: a copy of
`tests/markdown_index.rs` plus the five legs; the gitignored source is kept at
`.tmp/progress/abproto_writethrough.rs` as provenance. Seed: `N = 3`, ids `capture-0..2`, session ids
`sess-0..2`, `memory_type = "conversation"`, `tags = ["probe","capture"]`; notes at `captures/<row_id>.md`,
frontmatter `id: <row_id>` only, body = row content, hash over the exact bytes.

- **Marker:** `MARKER-WT-<pid>-<nanos>` — embed one instance in **capture 0's summary**; this run's
  instance was `MARKER-WT-10019-1796810698644568182`. The two grep legs scan for it with a recursive
  fixed-string byte match equivalent to `grep -rF`, reported separately for the notes folder and the
  storage root, so a re-run derives its own marker and searches for exactly it.

Run from the worktree root so `$PWD/../abproto-target` and `../abproto-wt-184.log` resolve inside
`.tmp/scratch/`. The command is the artifact's, byte-for-byte:

```sh
CARGO_TARGET_DIR=$PWD/../abproto-target \
  cargo test -p opencode-agents-memory --test abproto_writethrough -- --nocapture \
  2>&1 | tee ../abproto-wt-184.log
```

Expected: `test result: ok. 1 passed`. This issue is the tracked home of the numbers; `.tmp/` is
gitignored and is provenance only.

## Owned by

ADR-0039's scoping clause and the issue-184 status record landed in the same wave; this issue owns only
the semantic ruling.

## Comments

- **2026-12-10 — closed by owner ruling, no code.** A tier-1 capture summary is derived session data,
  scoped to the rows that carry `metadata.markdownRelPath`; arm A (a note per capture) is rejected, not
  deferred, because it re-materialises deleted rows (`3→2→3`, `upserted=1`). See `## Ruling` above for
  the reasoning and the decisive "delete must stick" test. The erasure gap the ruling leaves — a capture
  row derived from a purged session that stays retrievable — is scoped and costed in issue 188.


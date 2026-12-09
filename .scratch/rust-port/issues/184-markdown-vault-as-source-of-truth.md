# 184 — A Markdown folder cannot be the source of truth; `memoryBackend` is silently tolerated

Status: ready-for-agent — 2026-12-09 — phase 1 landed in 7102db9; phase 2's write-through item closed by measurement (issue 186): captured summaries are not folder-owned today, so a rebuild from the folder recovers 3 of 3 note-backed rows and 0 of 3 capture rows. Remaining phase 2/3 work: the web-ui/ capture screen and mtime-incremental scanning in crates/mem-portability/src/markdown.rs.
Filed: 2026-12-08 by the planning session, from
`.tmp/drafts/draft-20261208T0701Z-vault-rename-and-markdown-vault.md` Part B and the measurement
`.tmp/progress/measure-markdown-ab.md` — measured, not inferred. r5 incorporates plan gates 1–4
(`.tmp/progress/20261208-1015-…gate-1.md`, `…-r2.gate-2.md`, `…-r3.gate-3.md`, `…-r4.gate-4.md`).

## The gap

Upstream has a Markdown memory backend: `memoryBackend: "markdown"` plus `markdownPath` make a folder of
`.md` files the source of truth, with the database as a rebuildable semantic-search index
(`example/opencode-mem/src/config.ts:31-36`, walker `example/opencode-mem/src/services/markdown/`). This repo
has neither key nor walker. `FileConfig` (`crates/mem-core/src/config/schema.rs:425`, the
`define_file_config!` macro) is deliberately not `deny_unknown_fields`, so today

- a user who copies an upstream config writing `memoryBackend: "markdown"` gets a **clean config load**, and
- their folder is **never read** — nothing scans it, nothing errors, nothing warns.

That is the worst failure class of the feature: the user believes their notes are the store. The feature audit
ranks it **G2, "biggest gap"**; `docs/agents/testing.md:246-250` records all five upstream markdown test files
as `N-A` with exactly this note.

## What the measurement settled

`.tmp/progress/measure-markdown-ab.md` (`MEASURED`, real turso shard, 500-note git fixture):

- Design A (folder authoritative, reconcile deletes) turns a branch switch into `500 → 460 → 500` rows and
  handles a `git mv` as one delete + one insert (net 0 rows).
- Design B (DB authoritative, never deletes) holds `500 → 500 → 500` but leaks **501 rows for 500 files after
  one rename, permanently**: it has no delete path at all.
- 500 inserts alone cost 0.65–1.30 s before parsing or embedding, so "sub-second reconcile" is false.
- Under A a debounced watcher can observe a **half-checked-out tree** and delete rows about to return.

Owner ruling: **A with report-only deletion** — the folder is the source of truth, the DB is a rebuildable
index, vanished notes are *reported*, rows are deleted only on an explicit, state-bound confirmation.

## The defect in one line

`memoryBackend: "markdown"` resolves to nothing and the folder is never indexed — and once it is wired, the
danger is the mirror image: a checkout, a stash or a mid-sync folder must never delete a user's memories.

## Acceptance (phase 1)

- An absent `memoryBackend` resolves to `"database"`, `markdown_path` is `None`, and nothing scans.
- `memoryBackend: "markdown"` without `markdownPath` is a typed config error naming `markdownPath`; an
  unknown backend value is a typed error naming the key and the accepted values.
- Reconcile over a folder with missing notes reports them, deletes nothing, and returns a token in the wire
  form `{n}:{first8}`.
- The token is byte-exact and scope-bound: two equal-cardinality path sets whose sorted newline join is
  identical produce different tokens; the same set under a different root (two real directories whose names
  differ in one invalid byte) or a different tag produces a different token.
- A pass whose walk could not enumerate a subtree produces **no missing set and no token**, with the
  directory in `errors`; `status` computes `missingCount` under the same rule.
- A filename that is not valid UTF-8 is a per-file error and is never indexed lossily.
- A partial checkout reports its missing set and deletes nothing; once the tree settles, the earlier token no
  longer matches and is refused with zero deletions.
- An in-place content edit re-inserts the row with one upsert, one embed, and `deleted == 0` — the hash, not
  the id or path, decides.
- A note with a frontmatter `id` keeps one row across a rename; a bare note's rename is a *reported* pair that
  one confirmation heals.
- `POST /api/markdown/reindex` with no body answers `200 success:true` with `deleted: 0` and the token; a
  present-but-mismatched `confirm` is a `409` with a fixed body, and a concurrent reconcile is a distinct
  `409` — neither is a 500.
- Both routes are in `ROUTE_TABLE` (auth-walled, pinned at 49 rows), and the encrypted verbatim tier is
  untouched: no `mem-portability` → `mem-vault` edge, so a `.md` note can never land in it.
- A process launched with `memoryBackend: markdown` indexes the folder without waiting for an interval and
  still shuts down cleanly; the first pass is observable before shutdown.

## Out of scope (phase 2/3)

Write-through on capture and the resulting `not_erased` amendment; the `web-ui/` screen; `notify`/watch and
mtime-incremental scanning; an assertion that a running poll observes the cancel flag at its next tick;
the `mem-vault` → `mem-verbatim` crate rename; anything under `example/opencode-mem/`.

## Comments

- 2026-12-09 — The phase-2 write-through item closed by **measurement**, not by shipping arm A, at HEAD
  `27437ec` (`.tmp/progress/measure-writethrough-ab.md`). On a three-capture fixture arm A rebuilds
  **3 of 3** note-backed rows and arm B rebuilds **0 of 3** capture rows; under arm A a delete is
  resurrected by the next reconcile (**3→2→3**, `upserted=1`), while arm B stays deleted (**3→2→2**).
  Arm A is not a capture-only change: it is a policy over every mutating path that can touch a memory
  row — the four `mem-web` row routes, the prompt cascade, exact dedupe, the retention sweep and
  pin/unpin — hence phase-3-sized. The folder does not own capture rows today. Whether a tier-1 capture
  summary is user-owned memory or derived session data is a product question, filed as issue 186; the
  numbers live in issue 186 because `.tmp/` is gitignored.

- 2026-12-09 — `--rebuild` is closed as **not needed**, by READ of the code paths at HEAD `fb8681e`, not
  by argument and not by shipping a flag. A fresh root already indexes the whole folder: every note with
  no matching row becomes `Action::Insert` (READ `crates/mem-portability/src/markdown.rs:574`) and
  `insert_note` embeds the body (READ `crates/mem-portability/src/markdown.rs:676`); no watermark,
  manifest or "indexed" flag is consulted — `last_reconcile_at` (READ `src/markdown_port.rs:78`, served
  at `:102` and `:113`) is in-memory status only. Forced re-embedding is also not rebuild's job: a row
  whose `stored_hash` equals the note's hash short-circuits to `Action::Unchanged` (READ
  `crates/mem-portability/src/markdown.rs:550-551`), and model/dimension drift is repaired by
  `--mode=reembed-scope`, which re-embeds exactly the shards whose `embedding_fingerprint` differs from
  the configured one (READ `crates/mem-store/src/migration_service.rs:405-413`) and re-embeds `0` when it
  matches. So `--rebuild` would add three things with no caller and no documented need: a forced
  re-embed of hash-matching rows, a delete of rows without `markdownRelPath`, and metadata
  re-derivation. Inverted world: reopen this if a user needs vectors re-derived without the notes
  changing, or a row's metadata is found to disagree with its note while its content hash matches.

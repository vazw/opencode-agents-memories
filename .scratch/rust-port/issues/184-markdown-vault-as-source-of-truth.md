# 184 — A Markdown folder cannot be the source of truth; `memoryBackend` is silently tolerated

Status: ready-for-agent — 2026-12-08 — phase 1 planned in blueprint `20261208-1015-markdown-vault-r1`
(`.tmp/blueprints/blueprint-20261208-1015-markdown-vault-r1.md`, stamp `a8c718f92bf3`, AWAITING-APPROVAL):
validated `memoryBackend`/`markdownPath`, a folder walker/index in `mem-portability`, report-only reconcile
with a state-bound confirmation, a `reconcile-markdown` CLI mode, `GET /api/markdown/status` +
`POST /api/markdown/reindex`, and a 60 s poll.
Filed: 2026-12-08 by the planning session (HEAD `24e4903`, tree clean, level with `origin/main`), from
`.tmp/drafts/draft-20261208T0701Z-vault-rename-and-markdown-vault.md` Part B and the measurement
`.tmp/progress/measure-markdown-ab.md` — measured, not inferred.

## The gap

Upstream has a Markdown memory backend: `memoryBackend: "markdown"` plus `markdownPath` make a folder of
`.md` files the source of truth, with the database as a rebuildable semantic-search index
(`example/opencode-mem/src/config.ts:31-37`, walker `example/opencode-mem/src/services/markdown/`). This repo
has neither key nor walker. `FileConfig` (`crates/mem-core/src/config/schema.rs:432-551`) is deliberately not
`deny_unknown_fields`, so today

- a user who copies an upstream config writing `memoryBackend: "markdown"` gets a **clean config load**, and
- their folder is **never read** — nothing scans it, nothing errors, nothing warns.

That is the worst failure class of the feature: the user believes their notes are the store. The feature audit
already ranks it **G2, "biggest gap"**, and `docs/agents/testing.md:246-250` records all five upstream markdown
test files as `N-A` with exactly this note.

## What the measurement settled

`.tmp/progress/measure-markdown-ab.md` (`MEASURED`, real turso shard, 500-note git fixture):

- Design A (folder authoritative, reconcile deletes) turns a branch switch into `500 → 460 → 500` rows and
  handles a `git mv` as one delete + one insert (net 0 rows).
- Design B (DB authoritative, never deletes) holds `500 → 500 → 500` but leaks **501 rows for 500 files after
  one rename, permanently**, because it has no delete path at all.
- 500 inserts alone cost 0.65–1.30 s before parsing or embedding, so "sub-second reconcile" is false: the
  inserts, not the walk, dominate.
- Under A a debounced watcher can observe a **half-checked-out tree** and delete rows about to return.

Owner ruling: **A with report-only deletion** — the folder is the source of truth, the DB is a rebuildable
index, vanished notes are *reported*, and rows are deleted only on an explicit, state-bound confirmation.

## The defect in one line

`memoryBackend: "markdown"` resolves to nothing and the folder is never indexed — and once it is wired, the
danger is the mirror image: a checkout, a stash or a mid-sync folder must never delete a user's memories.

## Acceptance (phase 1)

- An absent `memoryBackend` resolves to `"database"`, `markdown_path` is `None`, and nothing scans.
- `memoryBackend: "markdown"` without `markdownPath` is a typed config error naming `markdownPath`.
- Reconcile over a folder with missing notes reports them and leaves every row intact; a confirmation token
  derived from the reported set is required to delete, and a stale token is refused.
- A partial checkout reports its missing set, deletes nothing, and leaves the rows and their embeddings intact.
- A note with a frontmatter `id` keeps one row across a rename; a bare note's rename is a *reported* pair that
  one confirmation heals.
- The two new routes are in `ROUTE_TABLE` (auth-walled, pinned), and the encrypted verbatim tier is untouched:
  a `<verbatim>` capture still lands in `mem-vault`, and a `.md` note never does.

## Out of scope (phase 2/3)

Write-through on capture and the resulting `not_erased` amendment; the `web-ui/` screen; `notify`/watch and
mtime-incremental scanning; the `mem-vault` → `mem-verbatim` crate rename; anything under
`example/opencode-mem/`.

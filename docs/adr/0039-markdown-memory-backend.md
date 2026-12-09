# 0039 — The markdown folder as a memory backend: source of truth, database as rebuildable index

- **Status:** Accepted (owner ruling, 2026-12-08)
- **Date:** 2026-12-08
- **Builds on:** the A/B measurement `.tmp/progress/measure-markdown-ab.md` — a prototype run in a
  detached worktree over a real `mem-store` shard with a 500-note fixture and three real
  `git checkout` transitions per arm. Both arms matched their predictions, so the measurement priced
  the promises instead of crowning a winner; the owner chose arm A with report-only deletion.
- **Decides:** `crates/mem-portability/src/markdown.rs` (walker, parser, `Reconciler`,
  `ConfirmationToken`), `crates/mem-core/src/config/schema.rs` (`MemoryBackend`, `markdownPath`),
  `crates/mem-web/src/api/markdown.rs` (two REST routes), `src/markdown_port.rs` (production adapter,
  `--mode=reconcile-markdown`, the poll).
- **Phase:** 1 of 3. Nothing here is a downgrade path for an existing root.

## Context

Upstream keeps every memory row in the database, with no on-disk copy a human can read, diff or
version. A markdown folder is the opposite trade: notes are plain text a user owns and commits, so
`git` — not the engine — becomes the history and the review surface.

Two designs were priced by measurement, not argument:

- **A (adopted)** — the folder is authoritative for the rows its notes own; the database is a
  rebuildable index. A vanished note is **reported** and deleted only on an explicit, byte-exact
  confirmation.
- **B (rejected)** — the folder only inserts and never deletes; the store keeps a `missing_on_disk`
  flag forever.

The measurement refuted two claims that had been made for B. Under B a `git mv` yields one extra row:
the old path stays missing-on-disk permanently, so "never delete" merely defers a deletion and leaks a
duplicate per rename, while A handles the rename as one removal plus one insert. And "sub-second
reconcile" is false for either arm: 500 inserts alone cost 0.65–1.30 s before parse and embed. The
measurement also showed that under A a debounced filesystem watcher can observe a half-checked-out
tree and delete rows about to return, so the backend **polls** instead of watching — safer, not just
cheaper.

## Decision

**The folder is the source of truth for the rows it owns; the database is a derived index.**

1. **Full scan every pass.** Walk `markdownPath` with `std::fs::read_dir` in `spawn_blocking`; skip
   dotted names, `.git`/`.svn`/`.hg`, `node_modules`, `.obsidian`, `.trash`, non-`.md` and **every
   symlink** (a symlink is a containment escape). Read and hash every file every pass — `git checkout`
   sets mtime, so an mtime early-out has a correctness hole — but embed only changed notes.
2. **Walk completeness gates the missing set.** `missing_on_disk` is non-empty only when every
   directory under the root was enumerated successfully. A `read_dir` open or iteration error anywhere
   aborts the missing set for that pass: `missing_on_disk == []`, `confirmation: None`, the directory
   path in `errors`. `status()` computes `missingCount` under the same invariant. A file that cannot be
   read, parsed, or whose name is not valid UTF-8 is a per-file `errors` entry, never a deletion.
3. **Report-only by default.** `reconcile(None)` never deletes. It reports the vanished notes and mints
   a `ConfirmationToken` iff the missing set is non-empty. `reconcile(Some(token))` re-walks, recomputes
   the token and deletes only on an exact match; a mismatch is `ConfirmationMismatch` with zero writes.
   The token is CAS over bytes — `(count, canonical root via as_encoded_bytes, container tag, sorted
   paths)` joined by `\0` — so it is injective and scope- and root-bound. The wire form is
   `"{n}:{first8}"` and is a contract; `--confirm` accepts it back verbatim. A token is never a count,
   a hash of a joined string, or a boolean.
4. **One poll, first pass immediate.** A constant `MARKDOWN_POLL_INTERVAL_SECS = 60` (not a config
   key). The first pass runs at spawn; then the loop selects the interval sleep against the launcher's
   cancel notify. One structured `markdown.pass` line per *effective* pass only, so a steady-state
   folder is silent.
5. **Two surfaces, one reconciler.** `GET /api/markdown/status` and `POST /api/markdown/reindex`, both
   `?tag=`-scoped; the CLI `--mode=reconcile-markdown` resolves the current directory's project scope
   through the engine's own `EnvResolver`. One `Reconciler` is single-flight: a concurrent call is
   `Busy`, never queued.

## Consequences

### Negative

- **Plaintext.** The folder holds note bodies in clear text. `databaseEncryptionEnabled` governs the
  database tiers and **never covered** this folder; a user who relied on it for confidentiality must
  not enable the markdown backend without their own disk protection.
- **Egress.** Reconcile embeds note text with the *configured* embedder. A remote `embeddingApiUrl`
  sends every note body off the machine. `<verbatim>` remains the only encrypted at-rest tier, and this
  backend is not it.
- **Path-derived ids.** A note with no frontmatter `id` takes an id derived from its root-relative
  path, so a bare-note rename is a removal plus an insert, not a move. A rename is reported and heals
  on confirmation; two byte-identical notes are never guessed at.
- **No erasure truth.** A note file is the row's content and its provenance, not a deletion ledger: a
  user `rm` of a note leaves the row until someone confirms the token. Erasure requests are the
  database's, not this folder's.
- **Cost scales with inserts.** Every pass reads and hashes the whole folder; the measured cost is
  inserts, and a large first index is seconds, not sub-second.

### Positive

- The folder is diffable, reviewable and versioned by the user's own tools; the index is rebuildable
  from it, so the database can be thrown away without losing the memories it derived. The index is
  rebuildable from it **for the rows its notes own** — a database row is **owned by** the folder only
  when it carries `metadata.markdownRelPath`. A row recorded only in the database has no file: on a
  three-capture fixture at HEAD `27437ec`, a rebuild from the folder alone recovered **3 of 3**
  note-backed rows and **0 of 3** database-only capture summaries, and recovered `id` + `content` only
  (issue 186).
- Nothing is deleted on a timer: a `git checkout` that looks like 40 deletions reports 40 and deletes
  0, and a mid-checkout tree either heals on the next pass or refuses a stale token.

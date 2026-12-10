# 184 — A Markdown folder cannot be the source of truth; `memoryBackend` is silently tolerated

Status: done — 2026-12-10 — phase 1 landed in 7102db9; phase 2's write-through item closed by measurement (issue 186): captured summaries are not folder-owned today, so a rebuild from the folder recovers 3 of 3 note-backed rows and 0 of 3 capture rows. The remaining phase-2/3 cancel-flag assertion closed on 2026-12-10 by two in-process paused-clock rows, one per flag read, each red under its own mutant (see `## Comments`); mtime-incremental (`notify`/watch) scanning closed by measurement on 2026-12-10 (see `## Comments`). No phase 2/3 item remains open.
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

Write-through on capture and the resulting `not_erased` amendment; the `web-ui/` screen (landed in `6060ad4`); `notify`/watch and
mtime-incremental scanning; an assertion that a running poll observes the cancel flag at its next tick
(**closed 2026-12-10**, `b4fd69d`, rows TP-1/TP-2 of `tests/markdown_poll_cancel.rs`);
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

- 2026-12-10 — The mtime-incremental (`notify`/watch) item closes as a **non-finding, by measurement**: the 60 s poll's full walk+read+sha256 pass is cheap enough that arm B buys nothing at the stated size, and arm B was never implemented, so nothing shipped. Measured at HEAD `297a029` on xfs/NVMe, warm cache, `--release`, driving the real `Reconciler::reconcile` with the shipped test seams (`FakeFacts`, `CountingEmbedder`); artifacts `.tmp/progress/measure-incremental-scan-ab.md` and its three accepted logs (plus four superseded preliminary logs).
  - Unchanged pass at 2000 × 2 KB: **43.7 ms** median (per-run medians 43.369 / 43.723 / 45.549; individual passes 43.0–48.3 ms) — 0.07 % of the 60 s interval. Walk 0.65–0.70 ms, 1.5 % of the pass (0.2–1.8 % across cells); read+hash 27.5 ms (`MODELLED`, 63 %); `stat` 4.3 ms.
  - 2000 × 32 KB: **443.6 ms** median (per-run 435.8 / 443.6 / 454.5) but individual passes run **326–538 ms** and one preliminary run's median was 598 ms — this cell **straddles the ~500 ms bar**; it does not clear it comfortably.
  - `stat` is 2.2–2.3 µs/note, flat in N. Arm B's cost is `DERIVED` as `A − read+hash + stat`: **20.6 / 181.0 / 106.2 ms** for 2000 × 2 KB / 2000 × 32 KB / 10000 × 2 KB. It is an **upper bound** on B, not a measurement.
  - Validity: 75 unchanged passes asserted `embed_calls=0`, `warmup_calls=0`, `scanned==N`, `unchanged==N`, `upserted==0`. Break-even, tagged by note size (`DERIVED` from the same medians): at 2 KB (21.9 µs/note) a pass equals the 60 s interval only near **N ≈ 2.7 M**; at 32 KB (≈221.8 µs/note) ≈ **270k** notes.
  - Qualifiers, read with the numbers: `FakeFacts` is in-memory, so A's totals are a **lower bound** against a real turso listing; read+hash is `MODELLED` (the same real functions in a test-local loop, cross-checked ≤ the real pass total); **arm B was never implemented**, so its mtime-miss, deletion-detection and token-byte-exactness costs are design costs from `.tmp/drafts/draft-20261209T2037Z-incremental-scan-ab.md`, never measured; no cold cache, no debug profile; the ~145 ms residual at 2000 × 32 KB is unattributed.
  - Conclusion, cost-based and not only correctness-based: ADR-0039 D1 (read and hash every file every pass) stands on cost too — a pass is 0.07 % of the interval at 2000 × 2 KB; only the 2000 × 32 KB cell sits at the bar, so revisit arm B if a real folder of thousands of ~32 KB notes is reported. `notify`/watch would ride the same pass and needs no separate decision. Remaining phase-2/3 item after this entry: the cancel-flag assertion — no test asserts that a running poll observes the flag at its next tick.

- 2026-12-10 — The cancel-flag assertion — this issue's last open phase-2/3 item — ships as **two in-process
  rows**, one per flag read in `spawn_poll` (`src/markdown_port.rs`: the loop-top check and the post-pass
  check), on a paused clock from the root package's new dev-only `tokio/test-util` feature
  (`#[tokio::test(start_paused = true)]`), so neither row depends on host timing:
  - `test_cancel_flag_is_observed_at_the_next_tick` — the loop is parked in the `select!` with `wake` never
    notified; the flag is set, the clock advances `MARKDOWN_POLL_INTERVAL_SECS`, and the row asserts
    `passes == 1`. Red under the mutant that deletes the loop-top read (`left: 2`, `right: 1`).
  - `test_cancel_during_a_pass_exits_without_the_tick` — the flag is set while pass 1 is blocked inside
    `reindex`, and no clock advance happens at all; red under the mutant that deletes the post-pass read
    (`the poll did not exit within 1024 scheduler yields`), because the loop then parks on a tick the paused
    clock never fires.
  - Run: `cargo test --test markdown_poll_cancel` → `ok. 2 passed`. The `wake` fast path stays untested and
    out of scope: a row that also called `notify_one()` would prove only that path, which is the confusion
    this item recorded. The dev-dependency does not leak into production: `cargo tree -e normal,features
    --workspace` lists no `test-util`, and a verbose `cargo build` passes tokio no `feature="test-util"` cfg
    (`test-util` there appears only in the declared-features `--check-cfg` list).
  - Corrected in rework (2026-12-10): the two `yield_now` calls once in TP-1 were margin, not load-bearing —
    the current-thread runtime parks the poll in the `select!` before the row resumes, measured 100/100 red
    under M1 with them deleted; blueprint Step 1.3, Determinism and [SECURITY & EDGE CASES] say otherwise and
    are superseded by the test comment at `tests/markdown_poll_cancel.rs:137-143`.

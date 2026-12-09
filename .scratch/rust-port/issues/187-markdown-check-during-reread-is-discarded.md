# 187 — A `Check folder` answered during the post-delete re-read is silently discarded

Status: done — 2026-12-10

Outcome and evidence under `## Comments` (2026-12-10). Filed text: names `web-ui/src/markdown.rs:482`, the post-delete re-read's
`view.set(status_view(answer))`, which replaces the whole `ScreenView` and therefore drops a report that
arrived while the re-read was in flight.
Filed: 2026-12-09 by the Markdown status-screen review (`.tmp/progress/20261209-1247-markdown-status-screen-r4.review-2.md`,
non-blocking observation), at HEAD `6060ad4`. `READ` from the code, not reasoned from the review text.

## The gap

`/markdown`'s confirm flow clears the report and token, then re-reads the status to refresh the counts
(`web-ui/src/markdown.rs:456-484`). The re-read ends with `view.set(status_view(answer))` (`:482`), a whole-view
replacement.

During that window `Check folder` is still clickable — the reviewer confirmed the click handler is reachable,
and `in_flight` only gates the confirm control. If the user clicks it, the check issues its own
`POST /api/markdown/reindex` and, on success, writes a fresh report into the view. When the older re-read's
response then lands, `view.set` overwrites the entire slot with a plain status view and the newer report is
gone. The user sees the check they just ran answer nothing.

No stale-token risk and no wrong deletion: the token is cleared before the re-read, so no confirm is reachable
while it runs. This is a discarded result, not a safety defect — which is why it did not block the wave.

## Why it is a record and not a rework

The window is the length of one status GET, and the outcome is a lost report the user can re-run. Fixing it
means deciding a precedence rule (apply counts only, or keep the newer report and drop the older re-read) and
pinning it with a deterministic row, which is bigger than the observation that raised it.

## Acceptance

- A `Check folder` whose report arrives while a post-delete re-read is in flight survives that re-read.
- The re-read still refreshes the counts and can never resurrect a cleared token.
- The rule is pinned by a row that fails if the re-read replaces the whole view again; a scripted delay (as the
  two existing race rows use) rather than a timing gamble.
- The fix introduces no new CSS class and no `styles.css` edit (census `254/227/22/5/0` + `205/205`).

## Out of scope

The other two races closed in that wave (mount-response tag guard, confirm unreachable during the re-read) —
already fixed and pinned. Nothing here touches the server-side token compare.

## Comments

- 2026-12-10 — Fixed as a **counts-only merge**. `apply_status_counts(current, answer)`
  (`web-ui/src/markdown.rs`) takes a `Ready` status answer onto a `Ready` slot as `Ready { counts: <the
  answer's>, report: <the slot's>, failure: <the slot's> }`; every other answer (`Disabled`, `Unavailable`,
  `Failed`, a 501) still replaces the slot wholesale. The post-delete re-read's `view.set(status_view(answer))`
  now reads the **live** slot after the await, so it can keep a report and never mint one. Why counts-only:
  the report (and its token) is the only artifact of the user's action and cannot be recomputed client-side,
  while the counts are derived and re-read only because the reindex DTO carries none. Named cost: the counts
  the re-read applies were snapshotted before the check's own pass, so for one render the counts line lags the
  report by one pass; the next check or tag switch refreshes it.
  - Rejected — *drop the older re-read entirely while a report is present*: the pre-delete counts on screen
    were snapshotted before the DELETE committed and count the rows just deleted, so skipping the merge leaves
    visibly wrong numbers.
  - Rejected — *gate `markdown-check` on `in_flight`*: it turns a permitted action into a silent no-op, needs
    new copy and an affordance, and fixes nothing structural — a larger diff for worse feedback.
  - Rows (wasm, `web-ui/tests/markdown.rs`): `test_a_report_that_landed_during_a_status_reread_survives_it`,
    `test_a_status_reread_refreshes_counts_without_resurrecting_a_cleared_report` (guard: green under the old
    stub, red only under a merge skipped when there is no report to keep),
    `test_a_failed_check_answer_survives_the_status_reread`,
    `test_a_non_ready_status_answer_still_replaces_the_view` (guard, including no token survives a 501). CDP
    row: `markdown_check_report_survives_the_post_delete_reread` (`web-ui/scripts/test-wave6-cdp.cjs`,
    scenario `markdown-slow-reread`, 700 ms delay on the second status GET; the second bodyless POST answers
    `missingOnDisk: []` so a fresh report and a resurrected one are distinguishable).
  - Mutants executed at the call site, both `web-ui/src/markdown.rs`:
    - **M1** — the re-read still ends `view.set(status_view(answer))`: `FAIL
      markdown_check_report_survives_the_post_delete_reread: the report that landed mid-re-read survives:
      null`.
    - **M5** — the merge is handed a view captured before the confirm cleared it (`let before_clear =
      view.get_untracked();`): `FAIL … a cleared report is never resurrected with its rows: 2` / `2 !== 0`.
      The pre-existing `markdown_confirm_is_unreachable_during_the_post_delete_reread` also reds under M5
      (`true !== false`) — the resurrected report carries its token, so a confirm reappears after the re-read;
      that row therefore pins the no-token-resurrection half independently of the new one.
  - Counts: wasm `366 → 370` (whole suite, 25 binaries, 370 passed / 0 failed), CDP `35 → 36` (`results.length
    36`, all PASS; the suite's `pageErrors` gate is inside `stats_renders_clean`, which passed). Class census
    unchanged (`sites=254 literal=227 const=22 brace=5 residue=0`, `emitted=205 hooks=205`); no new CSS class,
    no `styles.css` edit, no `data-testid` change,
    no `web-ui/Cargo.toml` or dependency change. The `deleted` line still disappears when a check runs
    (the `check` callback's `deleted.set(None)`), unchanged — the new CDP row deliberately does not assert it.

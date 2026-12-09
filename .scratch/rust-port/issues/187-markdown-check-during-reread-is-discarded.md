# 187 — A `Check folder` answered during the post-delete re-read is silently discarded

Status: ready-for-agent — 2026-12-09 — names `web-ui/src/markdown.rs:482`, the post-delete re-read's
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

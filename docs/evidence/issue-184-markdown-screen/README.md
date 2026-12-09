# Issue 184 — Markdown folder status screen, evidence

Wave: blueprint `20261209-1247-markdown-status-screen-r4` (SYS-APPROVED), HEAD `fb8681e`.
Deliverable: `web-ui/src/markdown.rs` (`MarkdownPanel` + its pure layer), the `/markdown` route,
the two pinned endpoints, eight CDP rows, and the `--rebuild` closure entry in issue 184's file.

**Revision every citation below is valid against** (`review-1` rework, worktree uncommitted):

| File | sha256 |
| --- | --- |
| `web-ui/src/markdown.rs` | `1224859a4090a0ea…` |
| `web-ui/tests/markdown.rs` (17 rows, 312 lines) | `7e92ed5066362c7a…` |
| `web-ui/scripts/test-wave6-cdp.cjs` | `e22e0f32d4ebd6c0…` (= the CDP run's `scriptSha256`) |

Line numbers are secondary keys: each row is named beside its line, so a future shift is a rename,
not a lost fact.

## Class-site census (must stay identical — this screen adds zero sites)

```
$ cd web-ui && node scripts/check-class-coverage.mjs --self-test --min-emitted=191
SELFTEST 9/9
sites=254 literal=227 const=22 brace=5 residue=0
emitted=205 hooks=205 missing=0 dead=0 unresolved=0          (exit 0)

$ cd web-ui && node scripts/check-token-coverage.mjs --self-test
SELFTEST 2/2 ; missing=0 dead=0                              (exit 0)
```

`grep -nE 'class\s*=' web-ui/src/markdown.rs` prints nothing (exit 1, doc comments included): the
panel passes no `class` prop to `StateBlock`, so every outcome is discriminated by its own testid
plus its copy, and no `state-*` modifier is emitted (blueprint D2/D7).

## Wasm suite

```
$ cd web-ui && cargo test --target wasm32-unknown-unknown
suites=24 passed=366 failed=0                                (exit 0)
```

Baseline at `fb8681e` is 347 `#[wasm_bindgen_test]` attributes. This wave adds 19, not the
blueprint's stated 17: 17 in `tests/markdown.rs`, 1 in `tests/api_paths.rs`, and 1 in
`tests/nav.rs` (`test_markdown_screen_is_live_and_consumes_the_markdown_endpoints`, which the
blueprint's own Files list for `nav.rs` requires). The 17th `markdown.rs` row
(`test_tags_failure_names_the_roster_not_the_folder`) exists because review-1 N-2 asked for the
`/api/tags` failure to carry its own sentence. 347 + 19 = 366.

## Mutant rows (line cites re-derived from the final source, not carried forward)

Each mutation was applied to the shipped `web-ui/src/markdown.rs` (or `paths.rs`), its row run, and
the file restored. Logs: `.tmp/artifacts/issue-184-markdown/mutants/`, `…/rework-mutants/`.

| Mutant | Distinguishing input / mutation | Row | RED line |
| --- | --- | --- | --- |
| M1 | `enabled` ignored: `Ok` always builds `Ready` | `test_status_view_disabled_renders_the_disabled_arm` | `tests/markdown.rs:81` `left: Ready { … }` |
| M2 | fallback to the user roster | `test_select_tag_on_an_empty_project_roster_answers_none` | `tests/markdown.rs:99` `left: Some("fixture-user")` |
| M3 | indexed/missing swapped | `test_counts_line_names_files_indexed_and_missing` | `tests/markdown.rs:105` `"12 notes on disk · 2 indexed rows · 10 missing"` |
| M4 | raw millis rendered | `test_reconcile_line_none_reads_never_in_this_process` | `tests/markdown.rs:121` `Last reconcile: 1765000000000` |
| M5 | mismatch mapped to `Busy` | `test_reindex_409_mismatch_is_the_stale_token_arm` | `tests/markdown.rs:132` `left: Busy` |
| M6 | status-only `409 => StaleToken` | `test_reindex_409_busy_is_its_own_arm` | `tests/markdown.rs:142` `left: StaleToken` |
| M7 | `status >= 400 => Failed` | `test_reindex_200_business_error_is_not_a_server_error` | `tests/markdown.rs:151` `left: Failed("server error 200: markdown backend is not enabled")` |
| M8 | one character drifted in a wire constant | `test_wire_copy_matches_the_server_constants` | `tests/markdown.rs:159` `"…missing sets"` |
| M9 | `confirm_token` accepts `missing.is_empty()` | `test_confirm_token_requires_both_a_token_and_a_missing_set` | `tests/markdown.rs:170` `left: Some((0, "2:5f3c9a1b"))` |
| M10 | `confirmation` dropped from the projection | `test_report_view_carries_the_token_and_missing_set` | `tests/markdown.rs:202` `left: None` |
| M11 | `apply_reindex_failure` keeps the report | `test_a_failed_reindex_drops_the_token` | `tests/markdown.rs:216` `a failure drops the report and its token` |
| M12 | remainder count hard-coded to 0 | `test_missing_preview_caps_the_list_and_counts_the_rest` | `tests/markdown.rs:230` `left: 0` |
| M13 | `applies_to` keeps only the non-empty guard | `test_stale_answer_from_another_tag_is_dropped` | `tests/markdown.rs:240` `assertion failed: !applies_to(OTHER_TAG, TAG)` |
| M14 | token in the query, not the body | `test_reindex_spec_carries_the_token_in_the_body` | `tests/markdown.rs:252` `("confirm","2:5f3c9a1b")` in the query |
| M15 | report-only pass sends `{"confirm":""}` | `test_report_only_spec_sends_no_body` | `tests/markdown.rs:272` `Some(Object {"confirm": String("")})` |
| M16 | disabled copy loses the plaintext fact | `test_disabled_copy_names_the_config_keys` | `tests/markdown.rs:292` copy reads `unencrypted` |
| M17 | `/api/markdown/status/` template typo | `test_markdown_endpoints_are_the_two_pinned_routes` | `tests/api_paths.rs:141` `left: "/api/markdown/status/"` |
| M18 | mount status answer applied **without** `applies_to` (`load_status.run(current)` replaced by the old inline fetch) | `markdown_mount_answer_from_a_previous_tag_is_dropped` (CDP) | `scripts/test-wave6-cdp.cjs:584` `+ '/slow/a'` / `- '/fast/b'` |
| M19 | clear-then-reread inverted: the report-clear moved **after** the status re-read | `markdown_confirm_is_unreachable_during_the_post_delete_reread` (CDP) | `scripts/test-wave6-cdp.cjs:600` `no confirm is reachable during the re-read: true` |
| M20 | `/api/tags` failure classified with `MARKDOWN_UNAVAILABLE_COPY` | `test_tags_failure_names_the_roster_not_the_folder` | `tests/markdown.rs:304` `the roster failure does not borrow the status endpoint's sentence` |

Restore verified after every mutant (`restored: True`), and the wasm suite re-ran green after the
last restore.

## Review-1 rework (two blocking defects, one cosmetic)

- **D-1** — the mount status answer bypassed `applies_to` (`markdown.rs:495` before the fix). The
  mount now runs the shared guarded path: `load_status.run(current)` (`markdown.rs:520`), so a tag
  switch inside the mount fetch drops the previous tag's answer. Mutant M18, row
  `markdown_mount_answer_from_a_previous_tag_is_dropped`.
- **D-2** — `in_flight` dropped and the report survived across the post-delete status re-read
  (`markdown.rs:431-458` before the fix), leaving the old token's confirm clickable. The order is now
  clear-then-reread (`markdown.rs:456-…`): the report (and its token) is cleared before the re-read
  starts, and `in_flight` stays raised until it finishes. Mutant M19, row
  `markdown_confirm_is_unreachable_during_the_post_delete_reread`.
- **N-2** — a `/api/tags` failure now answers `tags_failure_copy` (`markdown.rs:318`), which renders
  `MARKDOWN_TAGS_FAILED_COPY` (`markdown.rs:66`) plus the bounded `ApiError` Display, instead of
  reusing `status_view`'s "markdown backend is not wired" sentence. Mutant M20.

## CDP rows (browser-mounted panel)

```
$ cd web-ui && LANE_PAGE_ID=<dedicated target> WEBUI_DIST=$PWD/dist \
    W6_TEST=all node scripts/test-wave6-cdp.cjs
results.length 35 ; PASS 35 ; FAIL 0   (8 markdown cases, 27 pre-existing)
pageErrors empty in every case ; one scriptSha256 e22e0f32d4ebd6c0…
```

```
PASS markdown_screen_mounts_and_reports_the_folder
PASS markdown_disabled_renders_the_refusal_and_offers_no_reconcile
PASS markdown_no_tags_renders_the_info_arm_and_issues_no_status_fetch
PASS markdown_confirm_flow_issues_report_then_confirmed_post
PASS markdown_stale_token_409_is_its_own_arm_and_drops_the_confirm
PASS markdown_busy_409_is_distinct_from_a_stale_token
PASS markdown_mount_answer_from_a_previous_tag_is_dropped
PASS markdown_confirm_is_unreachable_during_the_post_delete_reread
```

Bundle served (dist built from the final source at `2026-12-09T14:23Z`):
`web-ui-a06df98dfd710778_bg.wasm`, `web-ui-81d73318ecabf783.js`, `styles-7292f471dd4c4956.css`.
Fixture: `web-ui/scripts/fixtures/issue-118-wave6.json` sha256 `d16b2a0f89bba7a7…`.
Per-case artifacts (`results.json`, DOM dumps) live under `.tmp/artifacts/issue-184-markdown/` —
`.tmp/` is gitignored, so the rows above are the durable record.

The two ordering rows need a slow response to have a window at all; both use an in-fixture delay
(`markdown-slow-mount`: the first tag's status answers after 700 ms; `markdown-slow-reread`: the
post-confirm status re-read answers after 700 ms). No production code knows about either scenario.

## Screenshots

- `docs/evidence/issue-184-markdown-screen/screenshot-light.png` — sha256 `4ebd89e8e4212fea…`
- `docs/evidence/issue-184-markdown-screen/screenshot-dark.png` — sha256 `4774d5b73bb1d77b…`

Both are `/markdown` with the enabled fixture (12 notes on disk · 10 indexed rows · 2 missing, folder
`/home/agent/notes`), captured read-only at 1280 × 900 from the dist the CDP rows ran against.
Re-captured after the rework: the panel's rendering did **not** change (byte-identical PNGs), so the
two files are the originals.

Visual comparison against `/verbatim` (captured in the same session,
`.tmp/artifacts/issue-184-markdown/verbatim-light.png`): the markdown panel reproduces `/verbatim`'s
shape — one card, an `<h2>`, a full-width native tag select, then a thaw table — with a selected nav
row and the same base styling; the only structural additions are the table itself, the `Check folder`
button, and the report block, all unstyled native/thaw elements rather than new classes.

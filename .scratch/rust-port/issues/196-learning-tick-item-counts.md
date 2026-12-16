# 196 — profile.learning_tick carries accepted and dropped item counts

Status: done — 2026-12-16 — accepted/dropped item counts landed on profile.learning_tick; see ## Wave record
Filed: 2026-12-16, out of issue 180's 2026-12-15 measurement (commit `f27e677`) and the owner ruling of
2026-12-16 ("Neither yet — gather more data first").

## The defect

`docs/evidence/issue-180-drop-rate-20261215/MEASUREMENT.md:61` records that `profile.learning_tick`
carries only `due`, `completed` and `failed`. The overall item-loss rate across all completed ticks
(83 tick events with `completed > 0` in the 2026-12-01..14 window) is therefore unmeasurable: the
17.99% figure applies only to the 19 drop-carrying rounds that emitted `profile.learning_items_dropped`.

## Owner ruling (2026-12-16)

"Neither yet — gather more data first." No policy B or C is implemented; issue 180 keeps
`Status: **ready-for-human**`. This issue is instrumentation only: the counts needed to measure overall
item loss are added to the existing tick log line.

## What changed

| Symbol / site | Change |
|---|---|
| `crates/mem-profile/src/learning_service.rs:187-195` (`LearningOutcome::Completed`) | now `Completed { prompts, accepted, dropped }` |
| `crates/mem-profile/src/learning_service.rs:466-469` | `accepted` (preferences + patterns + workflows survivors) and `dropped_count` (`dropped.len()`) computed once, before the drop-event branch and before the merge moves `updates`; the existing `profile.learning_items_dropped` event keeps its shape |
| `crates/mem-profile/src/learning_service.rs:610-614` | the sole `Completed` construction carries `accepted` and `dropped_count` |
| `crates/mem-bridge/src/profile_learning.rs:69-82` (`LearningTick`) | adds `pub accepted: usize` (`:75`) and `pub dropped: usize` (`:77`); `Default` leaves both 0 |
| `crates/mem-bridge/src/profile_learning.rs:284-296` (`run_due` `Ok` arm) | `Completed { accepted, dropped, .. }` increments `tick.completed` and adds with `+=` to `tick.accepted` / `tick.dropped` before pushing the outcome |
| `crates/mem-bridge/src/engine.rs:1584-1593` | `profile.learning_tick` detail adds `"accepted": tick.accepted` and `"dropped": tick.dropped` |

## Counting rules (read before adding drops to a denominator)

- Counts are integers only: `due`, `completed`, `failed`, `accepted`, `dropped`. Never a prompt, profile
  text, description, session id, identity or model output (the tick-log test asserts a reply canary is
  absent from the log file).
- Only `LearningOutcome::Completed` outcomes contribute to `accepted`/`dropped`. Failed rounds —
  including an enumeration failure, a shape-fault `Payload` error, or a store failure after validation —
  add 0 to both; they are counted in `failed`, not in the item counts.
- A round that fails after emitting `profile.learning_items_dropped` (a merge/update error) leaves an
  event whose drops are not in any tick's `dropped`. That is deliberate: the tick counts measure
  completed-round item loss.
- On the external fallback path the counts are the external reply's survivors and refusals, matching
  the drop event (computed after the fallback reply replaces the native one).
- `due == 0` ticks emit no `profile.learning_tick` line at all (`crates/mem-bridge/src/engine.rs:1581-1583`
  `continue`s before the log). Ticks that do reach the log on the no-Learn-job path or the
  enumeration-failure path carry `accepted=0, dropped=0` via `LearningTick::default()`.

## Tests (all offline; fake gateway / temp store)

- `test_completed_outcome_reports_valid_and_dropped_item_counts` (`crates/mem-bridge/tests/profile_salvage.rs`)
- `test_completed_outcome_reports_accepted_when_nothing_dropped` (`crates/mem-bridge/tests/profile_salvage.rs`)
- `test_completed_outcome_counts_come_from_the_fallback_reply` (`crates/mem-bridge/tests/profile_salvage.rs`)
- `test_run_due_tick_sums_accepted_and_dropped_over_completed_rounds` (`crates/mem-bridge/tests/profile_learning_wiring.rs`)
- `test_learning_tick_log_carries_accepted_and_dropped_counts` (`crates/mem-bridge/tests/profile_learning_wiring.rs`)

## Wave record

Closed 2026-12-16 by blueprint `20261216-0604-issue196-learning-tick-counts-r2` (sha256 `95039bc0579a`,
SYS-APPROVED 2026-12-16T06:35Z). Landed `LearningOutcome::Completed { prompts, accepted, dropped }`
(plus its `profile.learning_items_dropped` consumers and every existing `Completed` test site),
`LearningTick { accepted, dropped }` summed in `run_due`, and the two new integers on the
`profile.learning_tick` log detail. RED→GREEN: the three round tests failed to compile with E0559
(`LearningOutcome::Completed` has no field `accepted`/`dropped`) before the enum change; the two tick
tests failed with E0609 (unknown field on `LearningTick`) before `LearningTick` changed; after the
change both new wiring tests passed and the full `profile_learning_wiring` binary passed 24/24.
No policy B or C landed; issue 180's `Status: **ready-for-human**` line is unchanged. The historical
`docs/evidence/issue-180-drop-rate-20261215/MEASUREMENT.md` is untouched.

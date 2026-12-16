# 180 — the salve absorbs the native arm's invalid items and never consults the external arm

Status: **done** — 2026-12-16 — policy B landed (trigger `dropped.len() > accepted`); see ## Wave record.

## Symptom

The learner reports `profile.learning_items_dropped` and loses items that a second arm demonstrably returns
validly — without ever asking it.

## Mechanism (READ from source, not inferred)

`crates/mem-profile/src/learning_service.rs` calls `gateway.external_complete` at exactly two sites:

- `:419` — the native arm returned `AnalysisError::Provider` (a transport fault), and an external provider is
  configured.
- `:443` — `parse_analysis(&raw)` returned `Err`, and the fault is `ProfileError::Payload`, and the reply came
  from the native arm (`from_native`), and an external provider is configured.

After issue 179 W1's per-item salve, a native reply that is parseable JSON but carries individually-invalid
items no longer returns `Err`. `parse_analysis` returns `ValidatedAnalysis { updates, dropped }`; `dropped`
(`:456`) is consumed only by the `profile.learning_items_dropped` event (`:463-480`) and a count at `:515`.
It never reaches either fallback site. The round merges the surviving items and ends.

Before W1 the same reply raised `ProfileError::Payload` and the external arm ran. The salve bought per-item
resilience and, on this path, traded away the arm that produces valid items.

*(2026-12-15: `:419` and `:443` are the only two call sites at HEAD `f357f84`. A future policy-B fix would
add a third `external_complete` call in the `Ok` arm of the `parse_analysis` match; this note exists so
the two-site count is read as pre-fix state. No code changes in this wave.)*

## Evidence (MEASURED 2026-12-01)

*(Superseded 2026-12-15 for counts: the tracked 2026-12-15 measurement covers 2026-12-01..2026-12-14 and
finds 19 `profile.learning_items_dropped` events across 83 `profile.learning_tick` events with
`completed > 0`; the two 2026-12-01 events below are a dated subset. See `## Comments` and
`docs/evidence/issue-180-drop-rate-20261215/MEASUREMENT.md`.)*

Source: every retained learner log (`~/.opencode-mem/opencode-mem.log` plus `opencode-mem-YYYY-MM-DD.log`
rotations), copied read-only into `.tmp/scratch/` and grepped; the live directory was not touched.

Two events exist, both 2026-12-01, both native arm:

| ts (+07:00) | session | accepted | dropped |
| --- | --- | --- | --- |
| 16:08:28 | `ses_dcf45ce6…` | 8 | 9 |
| 16:31:45 | `ses_dcf1cf64…` | 2 | 3 |

| field | rule | count |
| --- | --- | --- |
| `preferences.confidence` | `out_of_range` | 8 |
| `preferences.evidence` | `not_array` | 3 |
| `workflows.steps` | `not_array` | 1 |

The event is content-free by design (field + rule only), so the offending values are not recorded. The rules
match the prompt's own spec being ignored: `USER_PROFILE_LLM_CONFIDENCE_MAX = 1.0` (`validation.rs:30`), the
prompt asks 0.3-0.5, the schema declares `minimum: 0, maximum: 1`; `evidence` is declared
`{"type": "array", "items": {"type": "string"}}` and arrived as a scalar.

Prior evidence that the other arm does better on the same class: the 178 wave measured the external arm
returning a valid tool call with 9 preferences carrying `confidence` + `evidence`
(`.tmp/progress/179-learning-round-analysis.debug-1.md`).

## Why "just fix the prompt" is not the fix

1. It was already tried and rejected: 178's decision record lists "repairing the native prompt only (2/2
   samples ignored the existing instruction)" among the rejected alternatives.
2. The host route enforces no schema (`crates/mem-ai/src/provider/opencode_host.rs:838-846`), so the native
   model receives no structural pressure to satisfy the declared shapes.

## Candidate policies (none chosen)

| # | rule | cost |
| --- | --- | --- |
| A | fall back when `accepted == 0` | one extra external call only on a fully-dead round |
| B | fall back when `drops > accepted` | one extra call on a majority-bad round |
| C | keep the salve, accept the loss | zero extra latency, items lost silently |

The external arm takes **154–220 s** on the production body (measured 2026-11-30, `analysis_schema()` +
`tool_choice:"required"` + the 32 826-char user prompt). A blanket "fall back whenever `dropped` is
non-empty" is therefore roughly a 2× learning-tick latency increase to recover a single bad item, which is why
it is not listed as a candidate.

## What would settle it

The per-round drop rate over a day of ticks: how many rounds carry `dropped`, and what fraction of items per
round are lost. With that number, policy A/B/C is a cost comparison rather than a guess. Reading rule: the
rate comes from `profile.learning_items_dropped` events divided by `profile.learning_tick` events whose
`completed` is non-zero — a tick that completed no round has no drops by construction and must not be counted
as a clean round.

## Criteria for any fix that is chosen (all offline)

Pinnable with a fake gateway, no live model:

1. A native reply with one invalid item and a configured external arm produces `external_calls == 1` (under
   the chosen policy), and the merged result is the external arm's.
   *(2026-12-16, policy B: the trigger is `dropped.len() > accepted`; a single invalid item with no accepted items (`accepted 0, dropped 1`) triggers, while one invalid item among accepted items triggers only when drops outnumber accepted.)*
2. A native reply with zero drops produces `external_calls == 0` — the salve must not cost a call when
   nothing was lost.
3. An external arm that is also invalid must not lose the items the native arm had accepted: the salve
   still applies, and the round still completes rather than failing.
   *(2026-12-16, policy B: an invalid or transport-failed external reply keeps native's salved analysis and completes; `AnalysisError::Storage` propagates.)*
4. The `profile.learning_items_dropped` event is still emitted, with the accepted/dropped counts of whichever
   reply is merged.
   *(2026-12-16, policy B: the event is emitted iff the merged reply has drops, with the merged reply's accepted/dropped counts — an external zero-drop reply emits no event.)*

## Not in scope

- Issue 179's R1 (the sentence-boundary trait splitter): closed as measurement — it repairs the `too_long`
  rule, which has fired zero times.
- Relaxing the validator to default `confidence`/`evidence`: invents data, and was already rejected in 178.

## Limits

*(Superseded 2026-12-15: the per-tick drop-rate measurement exists — 19 drop events / 83
`profile.learning_tick` events with `completed > 0` over 2026-12-01..2026-12-14 — and policies A, B and C
are priced in `## Comments` and `docs/evidence/issue-180-drop-rate-20261215/MEASUREMENT.md`. The n=2
limits below describe only the 2026-12-01 mechanism evidence.)*

n=2 rounds, one native model, one hour. Enough to prove the mechanism; not enough to price a 2× latency
change or to characterise the model's error rate.

## Comments

**2026-12-15 (issue 180):** Measurement landed (tracked record:
`docs/evidence/issue-180-drop-rate-20261215/MEASUREMENT.md`; read-only over
`~/.opencode-mem/opencode-mem*.log*`, window 2026-12-01..2026-12-14). No code change.

| Quantity | Value |
| --- | --- |
| `profile.learning_items_dropped` events | 19 |
| `profile.learning_tick` events with `completed > 0` | 83 (sum of `completed` = 85) |
| drop-carrying tick events | 19 / 83 = 22.89% |
| drop-carrying completed rounds (normalised) | 19 / 85 = 22.35% |
| accepted / dropped items across the 19 drop-carrying rounds | 228 accepted, 50 dropped (278 observed) |
| dropped share of items observed in those 19 rounds | 50 / 278 = 17.99% |

`profile.learning_tick` carries no accepted-item count, so the overall item-loss rate across all 83 tick
events is unlogged; 17.99% applies only to the 19 drop-carrying rounds and must not be extrapolated onto
every round.

| # | trigger | measured firing | cost |
| --- | --- | --- | --- |
| A | `accepted == 0 && !dropped.is_empty()` | 0 / 19 drop events; 0 / 83 tick events | one external call only on an all-dropped round; zero observed cost |
| B | `dropped.len() > accepted` | 5 / 19 drop events; 5 / 83 tick events = 6.02% | one +154–220 s call on those 5 ticks: +9.3–13.3 s mean per tick event (or 5 / 85 = 5.88% of completed rounds, +9.1–12.9 s mean per completed round; 770–1100 s over the window; worst case within the 390 s bound in issue 179 Q9) |
| C | none (keep the salve) | n/a | zero extra latency; 50 dropped items across the 19 drop-carrying rounds remain lost |

B's five trigger rows are `(8,9) (2,3) (6,7) (3,5) (2,3)` (27 dropped, 21 accepted); the other 14
drop-carrying rounds (23 dropped items) remain silent losses under B. A is observationally identical to
C on this window and its trigger is strictly inside B's. The record prices A/B/C; B vs C is the owner's
ruling. The 154–220 s external-arm cost is from `## Candidate policies` at `f357f84` lines 71–72
(measured 2026-11-30); issue 179 line 108 records it too.

**2026-12-16 (owner ruling):** "Neither yet — gather more data first." No policy B or C is
implemented; the Status line stays `ready-for-human`. Instrumentation landed as issue 196
(`.scratch/rust-port/issues/196-learning-tick-item-counts.md`): `profile.learning_tick` now carries
integer `accepted` and `dropped` counts on every logged tick, so the overall item-loss rate across
all completed ticks is readable from `profile.learning_tick` once issue 196 has landed.

**2026-12-16 (owner ruling — policy B):** This ruling supersedes the earlier 2026-12-16 owner ruling
`"Neither yet — gather more data first."` (at HEAD 5c978b6, :153-157) after issue 196 landed and
made the accepted/dropped tick counts readable; the earlier comment is left untouched. Owner chose
policy B ("go on B"; no fuller quote exists).

Policy B landed in `crates/mem-profile/src/learning_service.rs`: the trigger sits in the `Ok` arm of
the `match parse_analysis(&raw)` at HEAD 5c978b6 `:436` and evaluates `from_native &&
self.gateway.external_configured() && drops_outweigh_accepted(&analysis)`. The threshold is strict:
`dropped.len() > accepted`, where `accepted` is `accepted_count(&ProfileUpdates)` (the sum of the
three sections' lengths, the same helper the event uses). The `from_native` guard prevents a second
external call after a native transport fallback; the `external_configured` guard preserves the
no-provider rule. When the trigger fires, one external call is made: a parsed external reply
replaces the whole native `ValidatedAnalysis`; an invalid payload (`ProfileError::Payload`/`Json`) or
a provider transport fault keeps the native salved analysis and the round still completes; and
`AnalysisError::Storage` propagates as `ProfileError::Save`. Criterion reconciliations: criterion 1's
"one invalid item" is accepted 0 / dropped 1 (triggers), while one invalid item among accepted items
triggers only when drops outnumber accepted; criterion 3 is the invalid/transport-fault keep-native
rule plus Storage propagation; criterion 4's "still emitted" means emitted iff the merged reply has
drops, with the merged reply's counts (an external zero-drop reply emits no event). The ten pinned
test names in `crates/mem-profile/tests/learning_native_payload_fallback.rs`:
`test_policy_b_triggers_external_on_single_invalid_native_item`,
`test_policy_b_triggers_when_drops_outnumber_accepted`,
`test_policy_b_boundary_equal_drops_and_accepted_does_not_fall_back`,
`test_policy_b_zero_drops_makes_no_external_call`,
`test_policy_b_invalid_external_payload_keeps_native_salvaged_items`,
`test_policy_b_external_transport_fault_keeps_native_salvaged_items`,
`test_policy_b_event_and_outcome_use_merged_external_counts`,
`test_policy_b_unconfigured_external_keeps_native_without_call`,
`test_policy_b_after_native_transport_fallback_does_not_call_external_twice`,
`test_policy_b_external_storage_fault_propagates_without_merge`.

## Wave record

Closed 2026-12-16 by blueprint `20261216-1400-issue180-policy-b-r4` (`blueprint_sha256`
`22cc12698eda`).

Landed: `accepted_count(&ProfileUpdates)` and `drops_outweigh_accepted(&ValidatedAnalysis)` helpers in
`crates/mem-profile/src/learning_service.rs`, the policy-B trigger in the `Ok` arm of the
`parse_analysis` match (`from_native && external_configured() && drops_outweigh_accepted`), and the
inline accepted sum replaced by `accepted_count(&updates)`.

RED→GREEN: before the change `cargo test -p mem-profile --test learning_native_payload_fallback`
compiled and ran 16 tests with 10 passed, 6 failed — the six failing tests were
`test_policy_b_triggers_external_on_single_invalid_native_item` (`external_calls` 0, outcome
`{ accepted: 0, dropped: 1 }`), `test_policy_b_triggers_when_drops_outnumber_accepted`
(`external_calls` 0, outcome `{ accepted: 1, dropped: 2 }`),
`test_policy_b_invalid_external_payload_keeps_native_salvaged_items` (`external_calls` 0),
`test_policy_b_external_transport_fault_keeps_native_salvaged_items` (`external_calls` 0),
`test_policy_b_event_and_outcome_use_merged_external_counts` (native counts `{ accepted: 1, dropped: 3 }`)
and `test_policy_b_external_storage_fault_propagates_without_merge` (`Ok(Completed)` with native
counts instead of `Err`). After the change the same binary passes 16/16. The ten policy-B tests:
`test_policy_b_triggers_external_on_single_invalid_native_item`,
`test_policy_b_triggers_when_drops_outnumber_accepted`,
`test_policy_b_boundary_equal_drops_and_accepted_does_not_fall_back`,
`test_policy_b_zero_drops_makes_no_external_call`,
`test_policy_b_invalid_external_payload_keeps_native_salvaged_items`,
`test_policy_b_external_transport_fault_keeps_native_salvaged_items`,
`test_policy_b_event_and_outcome_use_merged_external_counts`,
`test_policy_b_unconfigured_external_keeps_native_without_call`,
`test_policy_b_after_native_transport_fallback_does_not_call_external_twice`,
`test_policy_b_external_storage_fault_propagates_without_merge`.

Regression results: `cargo test -p mem-profile --test user_profile_learning_confidence` 7 passed;
`cargo test -p mem-bridge --test profile_salvage` 9 passed; `cargo test -p mem-bridge --test
profile_learning_wiring` 24 passed; `cargo test --workspace` 371 suites, 3039 passed, 0 failed,
36 ignored — same suite count and ignored as clean HEAD, passed increased by exactly 10.

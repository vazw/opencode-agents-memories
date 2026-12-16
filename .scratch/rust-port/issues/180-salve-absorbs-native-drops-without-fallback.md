# 180 — the salve absorbs the native arm's invalid items and never consults the external arm

Status: **ready-for-human** — measurement recorded 2026-12-15 in
`docs/evidence/issue-180-drop-rate-20261215/MEASUREMENT.md`; owner to choose between policy B and
policy C.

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
2. A native reply with zero drops produces `external_calls == 0` — the salve must not cost a call when
   nothing was lost.
3. An external arm that is also invalid must not lose the items the native arm had accepted: the salve
   still applies, and the round still completes rather than failing.
4. The `profile.learning_items_dropped` event is still emitted, with the accepted/dropped counts of whichever
   reply is merged.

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

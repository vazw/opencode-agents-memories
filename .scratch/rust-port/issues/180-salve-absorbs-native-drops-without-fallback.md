# 180 — the salve absorbs the native arm's invalid items and never consults the external arm

Status: **needs-info** — waiting on the measurement named under "What would settle it": the per-round drop
rate over a day of ticks. Filed 2026-12-01 while closing issue 179's R1 (see `179-…` §"R1 closed"). Not
scheduled as work: the mechanism is proven, the price of every candidate fix is not.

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

## Evidence (MEASURED 2026-12-01)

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

n=2 rounds, one native model, one hour. Enough to prove the mechanism; not enough to price a 2× latency
change or to characterise the model's error rate.

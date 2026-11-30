# 179 — the learning round rejects the native arm's schema-incomplete reply and never falls back

Status: **done (code, two waves)** — wave 1 the native-payload fallback, landed in `7e59566` (2026-11-30);
wave 2 the learning provider ceiling plus the `provider`/`provider_kind` detail, landed in `3828972`
(2026-11-30, blueprint r3 `6efd626c09e3`). Deploy is owner-executed: build, stage into
`plugin/engine/linux-x64/`, restart, then live re-measurement. Until that restart the live learner keeps
failing on the previously deployed binary.
Filed: 2026-11-30, from the live-store check the owner asked for. Diagnosis: `.tmp/progress/178-learning-round-save.debug-1.md`.
Blueprint r3 `c94e9b9eb4b6` (two Plan Gate rejections: r1 `2b2f1eb9e9d9`, r2 `6395a4d22108`). Review: `.tmp/progress/178-learning-payload-fallback.review-1.md`.

## Symptom, measured on the live store

`profile.learning_round_failed: {"kind":"round","reason":"save"}` plus
`profile.learning_tick: {"completed":0,"due":1,"failed":1}` every 40–90 s from 2026-11-28T16:14 local.
First `save` at 2026-11-28T16:14:00; last completed round 2026-11-28T21:58:12. In `opencode-mem.log`,
41 occurrences in the current file and 185 in the rotated file.
Pending prompts froze at 85 of 175 for `vaz@siamstr.com` and 4 of 6 for `jakkaphat.j@bangmod.co.th`;
both profiles stayed at `last_analyzed_at` 2026-11-29T23:55:18Z. `profile_learning_lock` empty.

## Root cause

1. The native arm (`LazyHostCompletion`) POSTs `/api/experimental/generate/text`; the host returns
   HTTP 200 with parseable JSON whose `preferences[*]` carry only `category` and `description` — no
   `confidence`, no `evidence`. Measured on 2/2 samples, every item.
2. That route enforces no schema (`crates/mem-ai/src/provider/opencode_host.rs:838-846`), so
   `parse_structured_lenient` accepts the reply.
3. `validate_analysis_value` requires a finite `confidence` in 0..1 and a non-empty `evidence` array
   per preference (`crates/mem-profile/src/validation.rs:171-211`) and rejected it with
   `preferences[0].confidence must be a finite number between 0 and 1; preferences[0].evidence must be an array; …`.
4. The external-provider fallback was wired only for `AnalysisError::Provider`, so a transport-successful
   but schema-invalid native reply aborted the round before `mark_many` and reselected the same ten oldest
   prompts on the next tick. Perpetual.

Reproduced on read-only copies of both DBs with the captured 3329-byte reply driving the shipped
`LearningRound::run`: `Err(preferences[0].confidence must be …) / reason=save`, pending 85 → 85. A
schema-valid payload over the same copies gave `Ok(Completed{prompts:10})`, pending 85 → 75, in 0.28 s.

## Refuted routes (re-measured; do not re-walk)

Store write — refuted: a valid payload completes over the same copies, and a UNIQUE or store fault
would token `store`. `mark_many` — refuted: pending is exactly 85 across 41 failures and drops only when
the payload validates, and marks run after validation. Provider/config — refuted: `capture.dead_lettered`
(`opencode-go/beam-free`, `host_model_not_found`, 404) is the capture lane; the same model ref on the
generate route answers 200 for both learning prompts, and a transport fault would token `analysis`. The
20 NULL `user_id` rows and the 2 profile rows — not implicated. Model randomness — refuted: the omission
is systematic in both samples while the manual provider's payload carries the fields and completes.

## Change

- `ProfileError::Payload(String)` + `failure_reason::PAYLOAD = "payload"`, with its exhaustive
  `failure_reason()` arm; `validate_analysis_value` returns it and `AnalysisError::Parse` maps to it.
  `Json`, `Store`, `Analysis` and `Save` keep their existing tokens and producers.
- `LearningRound::run_locked` carries `(raw, from_native)` out of the existing native-or-external block:
  `true` on the native `Ok`, `false` on the external `Ok`. A payload-validation fault on the native arm is
  now fallback-eligible, guarded by `external_configured()` **and** `from_native`, so `external_complete`
  is reached at most once per round. Without the provenance flag the transport-fault → external →
  invalid-payload path called external twice; that was Plan Gate rejection 1.
- `profile_learning.rs` adds a content-free `errors` count and `first` field path to the failure detail,
  never the full message and never prompt text.

Seven tests, six HEAD-red against the measured reply pinned as a 3329-byte fixture: the primary fallback
(`Ok(Completed{prompts:10})`, ten rows marked, `external_calls == 1`), the no-external guard, the
provenance bound, the non-JSON no-fallback (`json`, `external_calls == 0`), and two event-detail shapes
(`errors:2 / first:preferences[0].confidence` and `errors:1 / first:preferences[0].description`). Mutants
for the dropped guard, a widened arm, a mis-mapped token and a hardcoded detail each redden their pinning
test; reviewer built five independently.

Measured: both clippy gates rc 0, `cargo fmt --all --check` rc 0, `cargo test -p mem-profile` and
`-p mem-bridge` rc 0. No commit by the implementing agent; no engine, `plugin/engine/`, store or log touched.

## Live re-measurement after the owner restart (the only real acceptance)

Read-only copies only. Pending falls per identity and stays down across ticks; `total_prompts_analyzed`
rises per identity; a `Profile refinement` changelog appears per identity. A round that completes but does
not mark, or a `reason:"payload"` that persists with the fallback configured, is a falsification.

## Residual, not fixed here

1. **Over-bound description deadlock (latent).** The stored `vaz` `preferences[0]` description is 509
   characters against the 500 bound, and the write path does not enforce it (`clean_data` /
   `merge_profile_data` copy items verbatim), while analysis rejects >500. Any reply echoing it deadlocks
   with `reason:"payload"`, `first:"preferences[0].description"` — now distinguishable, not prevented.
   Fix direction: clamp or drop over-bound descriptions at merge/write, or sanitise the loaded profile
   before prompt assembly.
2. **`errors` count can over-report.** The count splits the validation message on `"; "`; a model-produced
   key or value containing that sequence inflates it. Cosmetic (the token and `first` are unaffected) but
   the number is not authoritative.
3. **`AnalysisError::Parse → Payload` is unpinned.** No test constructs the `Parse` variant; the mapping is
   a source read only.

## Wave 2 — the 60 s provider ceiling (landed `3828972`)

After wave 1 deployed, the fallback fired correctly and the round then died one stage later:
`reason:"analysis"` after 206–214 s, twice. Cause, measured in-process over DB copies: the external manual
`openai-chat` arm hit `RemoteProviderConfig`'s 60 s default (`DEFAULT_TIMEOUT`) and `RetryPolicy` tripled
it, while the production body (36,387 B, `tool_choice:"required"`, full `analysis_schema()`, 32,826-char
prompt) answers HTTP 200 in 154 s with 9 preferences that all carry `confidence` and `evidence`. The
native arm answered Ok at 20–35 s with the wave-1 payload fault, so the fallback was working and the new
failure was downstream. Diagnosis: `.tmp/progress/179-learning-round-analysis.debug-1.md`.

`remote.timeout` is the only effective ceiling — `ProviderInner::budget()` clamps a per-request timeout
with `.min(config.timeout)`, so `AiProviderCompletion::with_timeout` above 60 s is a silent no-op.

Change: `MANUAL_LEARNING_CEILING` (300 s) and `build_learning_manual_provider` in `manual_provider.rs`,
called directly from `profile_learning.rs`; `build_manual_provider` still delegates to `DEFAULT_TIMEOUT`,
so auto-capture is unchanged by construction (host-unnamed capture passes no request timeout, and the live
config names the host, so capture never builds the manual provider at all). 300 s against a measured
154–220 s; 240 s rejected as inside the noise. Failure detail now carries `provider` and `provider_kind`
parsed from the `"{provider} {kind}: {message}"` head under `split_once(':')`, exactly two head tokens and
`^[a-z0-9-]{1,24}$` each; the tail is never logged.

Gate history: r1 `61b6ae65782f` rejected (false Step-1 gate claim, raw source grep pin, Fix-2 rows blind to
`rsplit` and to the length bound, wall-clock inside a Gate); r2 `4b4db57be45f` rejected on one item — the
`manual_learning_provider` wrapper was untested, so a body delegating to the 60 s constructor left all four
added tests green; r3 `6efd626c09e3` approved by a fresh gate after the wrapper was deleted and the
`code_only(SRC)` pin gained the two negative assertions.

Deploy for this wave: `cargo build --release`, then `mv -f` the binary into
`plugin/engine/linux-x64/opencode-agents-memory` with a `.pre-179-<UTC>` backup — `install`/`cp` fail with
`ETXTBSY` because the running engine executes that path. Owner restarts; then read-only re-measurement.

## Wave 2 live outcome (measured 2026-11-30T08:16Z, read-only copies)

Owner restarted at 15:14:28 local; pid 24273 execs `0201a3fd7fe3f6a5`, and `nm -C` shows
`mem_bridge::manual_provider::build_with_ceiling` in that image and absent from the
`.pre-179-20261130T081346Z` backup (`47b6cfd3b86f21a0`).

**The backlog drained before the restart, on the previous binary.** `vaz@siamstr.com` pending went
99 → 3 (163 of 166 ledger rows learned) and `total_prompts_analyzed` 1520 → 1600, with five
`Profile refinement` changelogs at 14:54–15:10 local — rounds that ran on `47b6cfd3`. The two failures
immediately before them (14:39:30, 14:46:35) were `reason:"payload"` with `errors` 2 / 1 and `first`
`preferences[0].description` / `workflows[0].description`, not `analysis`: the external arm was already
answering inside its 60 s ceiling by then. So the endpoint's latency recovered on its own and the 300 s
ceiling **has not been exercised in production** — it is insurance, not the thing that drained the queue.

Since the restart no round has run: `profile.learning_tick {"completed":0,"due":1,"failed":0}` because
pending per identity (vaz 3, `jakkaphat.j` 8) is below `userProfileAnalysisInterval` 10. The post-restart
acceptance "no `reason:\"analysis\"`" is therefore true and vacuous. `Profile refinement` per identity is
met for vaz only; `jakkaphat.j` cannot earn one until its pending reaches 10.

**Residual 1 is live, not latent.** The stored `vaz` `preferences[0].description` is 509 characters
against the 500 bound, so any reply that echoes it deadlocks with `reason:"payload"`,
`first:"preferences[0].description"` — the exact shape of the 14:39:30 failure. Rounds complete today only
because the model writes its own descriptions rather than echoing the stored one.

Also observed: two of the three pending `vaz` rows are 4.6–5.0 KB agent-orchestrator prompts
(`You are a subagent spawned by another session. BLUEPRINT: …`), captured into the learning ledger as if
they were user prose. Prompt-content selection is out of scope here but it feeds the learner noise.

## Residual, wave 2

4. **No retry seam.** `RetryPolicy` makes 3 attempts inside the learning lock, so a hung endpoint holds the
   lock for 3 × ceiling (900 s at the new ceiling). A cap needs a `mem-ai` change; out of scope here.
5. **`opencodeTimeoutMs` is dead config.** `host_provider.rs:106` uses `..Default::default()`, so the
   configured value is ignored and the native arm keeps a hard 90 s.
6. **The name pin has a decoy shape.** `let _ = build_learning_manual_provider;` plus an out-of-file 60 s
   wrapper keeps the pin green; the shipped state has no wrapper, and clippy flags the plain decoy form.

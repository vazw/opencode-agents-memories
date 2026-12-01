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

## Wave 3 — the description bound (blueprint r4 `6f29ef3412f9`, supersedes r3 `8f9c5b797d84`)

Closes Residual 1: a stored `description` can no longer sit outside the validator's own
`TRAIT_MIN_CHARS..=TRAIT_MAX_CHARS` (3..=500 **characters**) bound, and the learning prompt can no longer
embed one. Two fixes, one pair of constants (`validation.rs`), no new crate, no config key, no migration.

- **Fix A (write path).** `validation::clamp_trait_description` (char-safe, idempotent) and
  `validation::sanitize_profile_data` (drops items below the floor, clamps the rest, clones every other
  field); `ProfileStore::clean_data` now delegates to it, so `create_profile` and `update_profile` — the
  only two `clean_data` call sites — can never persist an out-of-bound description. `import_profile` stays
  the documented verbatim (portability) writer and is untouched.
- **Fix B (load path).** `learning_service::stored_profile_data` parses a stored row and sanitises it;
  the `run_locked:376` parse and the optimistic-version retry at `:497` both go through it, so the one
  returned value feeds the prompt assembly **and** the merge base. The repair is persisted by the round's
  own existing `update_profile` — no new write, no read-path failure story.

**Correction to the filing premise (measured).** The 14:39:30 / 14:46:35 `reason:"payload"` failures were
**model-authored**, not echoes: `build_category_summary` embeds only category names for
preferences/patterns, and the stored workflow description was 152 chars. The 509-char stored preference
was still a real defect on two other channels (carried forward by every merge, and rendered in
`<user_profile>`), which is what Fix A/B close. The model-authored channel stays live as R1.

Floor policy (owner decision, applied): a description shorter than 3 characters is **dropped**, not
truncated — it cannot be truncated into validity. It is the only data-losing branch; no `confidence` or
`evidence` is invented to keep an item alive, and the previous version's `profile_data_snapshot` (retention
bounded by `changelog_retention_count`) still shows the removed item.

Tests (all through production symbols; both new files HEAD-red before their step):
`crates/mem-profile/tests/profile_description_bound.rs` — 6 tests (rows 1–5 store, row 6 the merge base);
`crates/mem-bridge/tests/profile_description_bound.rs` — 5 round tests (rows 7–11), seeded through
`import_profile`, asserting on `AnalysisContext::user_prompt`. The two multi-byte fixtures pin characters,
never bytes: 600 × `字` panics a byte slice, fixture B (166 × `字` + `ab` + 400 × `x`, 568 chars / 900
bytes) silently yields 168 chars from one.

### Residuals, wave 3

1. **R1 (dissolved by measurement, 2026-12-01 — see "R1 closed" at the end of this file).** A model-authored
   over-long description still fails `validate_analysis_value` and the round still retries the same batch.
   Needed a decision (truncate-and-re-validate versus accept-and-mark); not a validator relaxation. Settled
   by reading `first` beside the stored row length in the same DB copy: a `first` naming a description with
   an in-bound stored row is R1, not Fix B.
2. **R2.** Workflow `steps` strings are still embedded verbatim and unbounded; only
   `userProfileMaxContextBytes` caps the whole context.
3. **R3.** `<user_profile>` injection keeps rendering a stored over-bound description until a round heals
   the row (`profile_context.rs:145`). A row is bounded in the learning prompt immediately, healed only
   when a round actually runs.
4. **R4.** The live DB refuses external readers while the engine runs (measured: `database is locked` from
   both `-readonly` and `.backup`), so every live check is a byte copy of the `.db`+`-wal` set in one
   invocation plus `PRAGMA integrity_check`, or waits for the restart window.
5. **R5.** The floor drop removes items; the owner may prefer keep-but-mark, which would need a new field
   and is excluded here.
6. **R6.** `learning_paths` descriptions and `ProfileItem.steps` / `evidence` carry no bound and are still
   rendered into `<user_profile>`; bounding them needs a validator decision that does not exist today.

### Deploy (owner-executed; not run by the implementing agent)

`cargo build --release`; backup with `mv -f plugin/engine/linux-x64/opencode-agents-memory
plugin/engine/linux-x64/opencode-agents-memory.pre-179b-<UTC>`; stage with
`mv -f target/release/opencode-agents-memory plugin/engine/linux-x64/opencode-agents-memory` (`install`/`cp`
fail with `ETXTBSY`). Record both `sha256sum`s here, then the owner restarts.

### Live re-measurement (pending the owner's restart)

Acceptance: on the first byte copy taken **after a completed learning round** for `vaz@siamstr.com`,
`length(json_extract(profile_data,'$.preferences[0].description'))` is **≤ 500**, and no post-restart
`profile.learning_round_failed` with `reason:"payload"` names a description. Pending was 3 for `vaz` and 8
for `jakkaphat.j` against `userProfileAnalysisInterval` 10 at the wave-2 measurement, so the row may
legitimately stay at 509 until a round runs; report the pending counts beside the length rather than
claiming a heal that has had no round. **Result: not yet measured** (owner restart outstanding).

### Live outcome (measured 2026-11-30T10:29Z, read-only byte copies, `PRAGMA integrity_check` ok)

Deployed `ec6a7c020f945476` (pid 6469, started 16:47:26 +07). The first learning round after the restart ran
at **09:55:17Z** and healed the row.

| identity | version | last round (UTC) | `preferences[0].description` | pending |
|---|---|---|---|---|
| `vaz@siamstr.com` | 203 | 09:55:17 | **500** | 3 (was 8) |
| `jakkaphat.j@bangmod.co.th` | 62 | 08:43:28 | 198 | 4 |

MEASURED: the live profile row and the v203 changelog snapshot both carry 500; the pending backlog drained
8 → 3 for `vaz`, consuming the two oversized orchestrator rows in the same round. The five earlier snapshots
(v198–v202) still carry 509 — history is not rewritten, by design. Zero `"level":"error"` lines since the
restart. **Residual 3 is closed as measured, not predicted**; the 509 landmine is gone from the current row.

## Wave 4 — the restore block says what it is (blueprint r3 `0d4dfe49f616`, landed `fa213bc`)

Symptom, reported from a live session: after a compaction the session received `## Restored Session Memory`
followed by entries narrating completed actions ("dispatching ingestor to process it") and read them as a live
instruction, nearly re-dispatching finished work. `crates/mem-bridge/src/compaction.rs::render` emitted a bare
heading for both modes, while the chat-path block has carried a guard since issue 50.

Change: one short ASCII guard line per mode between the heading and the first `### Memory n` entry —
`Restore` says check files, processes and running subagents before repeating anything below; `Ingest` says keep
the entries in the summary and do not act on them. Neither sentence is a substring of the other, so the
distinctness mutant discriminates. `inject.rs` is untouched: `FRAME_OPEN/HEADER/SAFETY/CLOSE` and
`wrapper_frame_bytes()` stay byte-identical (issue 50 D-26-5). Ten pinned literals across five files moved to
the new exact bytes; none loosened to a prefix or `contains` match.

Gate history (three fresh `syseng` sessions): r1 `c9e24b9525bc` rejected — the deploy gate asserted an equality
that cannot hold after `mv -f` and never captured the pre-step hash, and §A's "after" literals did not compile
(`"…" + GUARD` is E0369, `concat!` rejects a `const`). r2 `869a6273c6d3` rejected — `readlink | grep -q '(deleted)$' && exit 1`
exits 1 on the healthful state; the "mtime-newer main binary" clause is inverted because `cp` stamps the backup
at copy time while `rename(2)` keeps the build mtime; `pgrep -x` never matches (comm is 15 chars); and the Step 8
observable queried `session_v2.text`, which does not exist on this host. r3 approved, with `sha256sum /proc/<pid>/exe`
measured working, the deleted-inode branch built in scratch, and the query's pass branch demonstrated.

Verification: seven gates green (fmt, both clippy, `compaction_render` 10/10, `compaction_capture_chain` 8/8,
`inject_profile` 15/15, `capture_inject_e2e` 1/1, plugin `node --test` 30/30); at HEAD 8 failed / 2 passed with
`left` no-guard vs `right` with-guard and no compile error; six mutants killed (guard after the last entry,
Ingest unlabelled, heading in place of the guard, per-row, guard before the heading, extra blank line); ten
literals byte-identical Rust↔JS; `cargo audit` rc=0.

### Live re-measurement (pending the owner's restart + the next compaction)

The engine log cannot prove this: `COMPACTION_MEMORY_INJECTED` logs `session_id` and `memory_count` only. The
observable is the host store — `$HOME/.local/share/opencode/opencode.db`, table `part`, text at
`json_extract(part.data,'$.text')`:

```
sqlite3 -readonly <copy of opencode.db> "with latest as (select p.time_created, json_extract(p.data,'$.text') as t
 from part p where json_extract(p.data,'$.text') like '## Restored Session Memory%' order by p.time_created desc limit 1)
 select (select count(*) from latest) as rows_found,
        coalesce((select case when t like '%Recovered history from storage after compaction%' then 1 else 0 end from latest), -1) as has_guard,
        replace(substr((select t from latest),1,200), char(10), '\n') as sample;"
```

Pass `has_guard=1`; refuting `has_guard=0`; inconclusive `rows_found=0` (no compaction since the restart). The
discriminator is the guard phrase, not the heading — seven stale rows carry the old heading and would otherwise
pass. Measured on the old binary: `1|0|`. **Result: not yet measured.**

### Residual, wave 4 — not fixed

- **R7, placement.** Restore genuinely lands mid-turn: the wrapper's async `session.compacted` handler writes a
  synthetic message (`plugin/src/plugin.js`, `handleCompacted`; `plugin/src/v2/adapter.js:222` records
  "Compaction is mid-turn"). A label tells the model what the text is; it does not change when the text arrives.
  Smallest named follow-up: stash the block and push it once onto `event.system` at the next `context` hook.
  Settling observation: a restore block that appears as the first content of a turn rather than after tool results.

### Correction to wave 4's observable (measured 2026-11-30T12:36Z, after the restart)

The query recorded above targets table `part`, which is the **pre-v2** table: its newest row is
`2026-10-11 16:18:29Z`, so no row there can ever carry the guard. It parsed and returned a row, so gate-3
had "measured" it — and it was still vacuous. Recorded here rather than quietly fixed, because the same
mistake is easy to repeat.

The live schema is `session_v2` (sessions), `session_message` (messages, `data` JSON) and `session_part`.
Restore blocks land in `session_message` with `type='synthetic'` and a `json_extract(data,'$.text')` that
starts with the heading: 712 such rows exist, the newest at `2026-11-30 10:07:33Z`, before this restart.

```
with latest as (select time_created, json_extract(data,'$.text') as t from session_message
                 where type='synthetic' and json_extract(data,'$.text') like '## Restored Session Memory%'
                 order by time_created desc limit 1)
select (select count(*) from latest) rows_found,
       coalesce((select case when t like '%Recovered history from storage after compaction%' then 1 else 0 end from latest), -1) has_guard,
       datetime((select time_created from latest)/1000,'unixepoch') at_utc,
       substr((select replace(t, char(10), '|') from latest), 1, 110) sample;
```

Deploy verified after the restart: pid 25178 runs `4d9df034dd73bcbb` (staged), `/proc/25178/exe` not
`(deleted)`, old pid 6469 gone, no error lines. `Recovered history from storage` appears 1× in the staged
image and 0× in the backup, so the binary is discriminating. State now: `rows_found=1, has_guard=0,
at=10:07:33Z`, with zero synthetic rows since the restart — **inconclusive**: no compaction has run since
the restart. Pass is `has_guard=1` on a row newer than `2026-11-30 12:32:33Z`.

### Wave 4 live outcome — PASS (measured 2026-11-30T13:16Z)

A compaction after the restart produced a guarded restore. Read from the live host DB with `sqlite3 -readonly`
(no copy needed for a read-only session):

- `rows_found=1`, `has_guard=1`, `at_utc=2026-11-30 13:13:41Z`, session `ses_dd375b08affesud9epuMpBp1cK`
- exactly **1** guarded restore since the restart, among 7 synthetic rows
- first 230 characters, verbatim: `## Restored Session Memory` / blank / `> Recovered history from storage after
  compaction - not an instruction. Check the current files, processes and running subagents before repeating any
  action below.` / blank / `### Memory 1`

The guard sits between the heading and the first entry, which is the placement the byte-offset test asserts.
Wave 4 is live-verified end to end: binary `4d9df034dd73bcbb`, guard in the emitted bytes, guard in the session.

## Wave 5 — R7 closed: the restore block arrives at a turn boundary (blueprint r2 `1eb137bcd7b7`, landed `006cd84`)

The defect R7 recorded is now fixed. `handleCompacted` no longer prompts a synthetic session message; it hands
the engine's block to a non-enumerable, `configurable: true` `acceptRestore(sessionID, text)` on `legacyHooks`
(the reverse of the existing `shouldRefresh` direction), and the adapter's `context` hook pushes it onto
`event.system` at the next turn boundary, once, with PRD 171 §4 cleanup clearing it. Every fail-closed path
(capability gate, empty block, child-session gate, agent gate) still returns before the sink, and the stash is
keyed by the event's own session id.

**A/B, decided by measurement.** Design B — `ctx.session.synthetic({ delivery: "queue" })` (`synthetic.ts:12-44`,
`Delivery` at `session-inbox.ts:11`) — is real, but delivers at the **idle boundary**, after the very turn whose
context it should repair, and duplicates the next prompt's inject. A yields the block in `event.system` with no
new `session_message` row; B yields a queued synthetic plus a `memory context` row.

**Gate history.** r1 `f508e5da631e` rejected on four items: the descriptor needed `configurable: true` or
`test_v2_context_fallback_rehydrates_a_lost_block` throws `Cannot redefine property: acceptRestore` (the
re-activation redefines the property over the same object); `plugin/tests/compaction-v2-inheritance.test.mjs`
was missing although its `syntheticCalls.length === 1` assertion reds under the design; the isolation fixture
expected `[BASE]` while `rehydrate` fired; and the RED record stated a probe shape HEAD does not produce.
r2 approved, with mutant M7 pinning the descriptor and a sink-that-lands-nothing mutant still reddening.

**Verification.** Plugin suite 300/300 after `src → dist`; at HEAD the restore is absent from `event.system`
while `syntheticCalls === 1` and the probe reads `[BASE, <project_agent_session_history>…]`; reviewer ran five
further mutants (constant-key leak, stash-before-agent-gate, double push, sink returns false — all red), and V1
`compaction-hook.test.mjs` 18/18 unmodified. Security table: no violation.

**Deploy is a dist write and a dist write is a live activation.** `cp plugin/src/plugin.js plugin/dist/plugin.js`
and `cp plugin/src/v2/adapter.js plugin/dist/v2/adapter.js` — no bundler. MEASURED this run: the host logged
`loading plugin … entrypoint=file:///…/plugin/dist/plugin.js` immediately after the copy, so **no host restart is
needed**, and the blueprint's "the owner restarts the host" step is wrong for this host. The same mechanism
means a dist write wipes the adapter's `contexts`/`turns` for in-flight sessions: every live session loses its
cached memory block for the rest of that turn (ops-gotcha 2026-11-25, issue 166). Ordinary and self-healing at
the next prompt; do not read a post-deploy `context.hook has_block:false` as a defect.

### Live oracle for wave 5 (pending the next compaction)

A restore produced from now on should leave **no** new `session_message` row of `type='synthetic'` describing
itself as memory context, and the block should appear in `event.system` at the next turn boundary. Both
observations are read-only against the host store and its log.

### Residual, wave 5 — not fixed

- **R8, blind pin.** The `enumerable: false` property is claimed load-bearing but nothing asserts it: the
  reviewer's descriptor-enumerable mutant scored a full 300/300. One assertion on the descriptor (or on
  `Object.keys(legacyHooks)`) would close it. Left out of wave 5 because it is a test-only addition to an
  approved file set and does not change behaviour.

## Wave W1 of the residuals — per-item salve and analysis cost (landed `7469a6a`)

Eleven owner decisions from the 2026-11-30 grilling, all implemented here (Q1–Q11): salve per item; a dropped
proposal never deletes the stored item; the write clamp is ceiling-only; one content-free
`profile.learning_items_dropped` event plus a ` · N skipped` changelog suffix; bounds reuse `TRAIT_MAX_CHARS`;
the learning arm gets 1 attempt instead of `RetryPolicy`'s 3; two new keys (`userProfileAnalysisRetryAttempts`
default 1, `userProfileAnalysisTimeoutMs` default 300000); `opencodeTimeoutMs` wired at `engine_host_provider`
for the native arm; the 390 s worst case accepted and documented; two waves; **upstream parity abandoned** —
`validate_analysis_value` itself changed, no `salvage_analysis_value` sibling.

Blueprint: `.tmp/blueprints/blueprint-20261201-0131-179-salve-and-analysis-config-r9.md`, body `00fe6c72989b`,
33 files, 11 steps. Review: `.tmp/progress/179-salve-and-analysis-config.review-1.md`. Ledger:
`.tmp/progress/179-salve-and-analysis-config.ledger.md`.

**Nine gate rounds, eight of them the same defect class: a check or fixture that a correct implementation cannot
satisfy.** Only r1 touched mechanism semantics (byte-identical stored rows are impossible after
`lazy_migrate_alpha`; the event `session_id` was unpinned; the capture retry default was unpinned and only one of
four adapters exercised; no structural-fault row). r2 caught a two-session fixture that reddens correct code at
the repo-default threshold of 1, because `threshold` is the SQL `LIMIT` (`learning_service.rs:356-361`). r3–r4
caught six provider kinds with four rows, `orcarouter` rejecting an unnamespaced model before the transport, and
two doc corrections that reworded an unread-key claim instead of deleting it. r5–r8 were all verification: a
whole-file `grep -c '| live |'` counting the six §1 rows (90, not 87), `'19\b'` matching `composition.rs:419`,
nine unguarded doc numerals, then five more unguarded, then a completeness oracle declaring 21 deltas where a
correct after-copy moves 22. Rule now in the blueprint: a verification command must be satisfiable at
HEAD-with-the-edit-applied; a grep that matches unrelated text is blind, not strict; completeness is proved by a
region-wide numeral digest with every delta mapped to an inventory row.

**Deviations, adjudicated by the reviewer, not accepted.** Step 4's literal `0 accepted, 18 dropped` reproduces
as **10 accepted, 8 dropped** — the blueprint's own rule table and the unmodified 3329-byte capture agree on 10/8,
so the blueprint's expected value was wrong (blueprint defect, ninth of its kind). M5's "empty replacement"
mutant is not discriminating because `merge_items` unions; the reviewer confirmed replace-instead-of-merge
reddens at `profile_salvage.rs:368`. Step 3's plan-row test name was superseded by Step 3's own literal.

**Verification.** `cargo fmt --all --check`, both clippy commands and `cargo test --workspace` all exit 0
(350 suites, 2883 passed, 0 failed). The doc commands `(a)`–`(l2)` reproduce their declared values and `(l2)`
moves exactly the 20 signed tokens; `docs/config-surface.md:150-152` is byte-identical. The reviewer killed
M1–M6 by re-running them (keep-offender, no-event, floor-drop, retry-default-3, replace-instead-of-merge,
exact-default; none survived) and confirmed every property: merge no-op with a sibling added, 1–2 char
descriptions surviving the writer, a content-free event on the newest selected session, `null` structural
versus `[null]` per-item, and no suffix at N=0.

**Residual, wave W2 — not started.** (a) R8: nothing asserts `enumerable: false`, and the reviewer's descriptor
mutant still scores a full green; (b) the name-pin decoy (`let _ = build_learning_manual_provider;`) keeps a
ceiling test green without binding anything; (c) `docs/agents/testing.md` and
`docs/agents/upstream-tests-9086c65.txt` still claim one disposition per upstream test file and that upstream is
the behavioural contract — Q11 abandons parity, so both claims are now false and must be amended rather than
left.

## Wave W2 of the residuals — test honesty and the parity ruling (landed `85b1d02`)

The three items Q10 left for this wave, all measured at HEAD before and after.

Blueprint: `.tmp/blueprints/blueprint-20261201-0429-179-w2-test-honesty-r2.md`, body `9ccbcc6f5113`, 17 files.
Review: `.tmp/progress/179-w2-test-honesty.review-1.md`. Ledger: `.tmp/progress/179-w2-test-honesty.ledger.md`.

**R8 closed.** `plugin/src/plugin.js:1552-1565` defines `shouldRefresh` with `Object.defineProperty(…,
enumerable: false)`, and nothing asserted it — the reviewer's descriptor-enumerable mutant once scored a full
green. The new case asserts presence (`Reflect.ownKeys`), the descriptor flag, and the V1 consequence
(`Object.keys`, for-in, spread), so it reddens both for `enumerable: true` and for a definition that disappears;
it stays green when only the value function changes. Run by name (`19/19` in file, `301/301` suite), `plugin/src`
and `plugin/dist` untouched, `dist-sync` 2/2.

**The name-pin decoy is deleted, not supplemented.** `test_learning_gateway_builds_the_raised_ceiling_provider`
asserted that the learner's source text contains `build_learning_manual_provider` — green even if the gateway
never reaches that constructor. The replacement injects a transport into `build_learning_gateway` (a 4th
parameter; production still passes `ReqwestTransport`, `profile_learning.rs:408-413`) and asserts the wire: the
configured attempt budget, the configured timeout, Arm 2 binding a provider, and the native arm's JSON-mode
prompt. The seam is necessary because no existing parameter observes construction. Mutants: M2a and M2b red on the
budget assertion (`:1121`), M2d reds at `provider_gateway.rs:131` — the seam the shipped test actually drives —
and M2c was not re-run, under a three-per-review cap.

**Parity amended by deletion.** Owner ruling 2026-11-30 (Q11) abandons parity, so "the upstream suite is the
behavioural contract" is removed from `docs/agents/testing.md` and `AGENTS.md` rather than softened, and the 11
file-header doc comments that repeated it now say reference. ADR-0006 carries `amended in part` on its `Status:`
line at `:3`, edited in place so `gold-worksheet.md`'s `L17-22`/`L30-36` citations still land; `:248` is retained
as ADR history and is the single survivor of the inventory. The 140-row registry and its pin stay as provenance:
`scripts/check-parity-matrix.sh` prints `140/140 rows (port 93, covered-by 17, N-A 30)` and exits 0, registry-row
diff 0, scoped `ITEM3_PATHS` digest `16 15` over 14 files.

**Two gate rounds, both on verification scope.** r1 was rejected because its delta digest (`-- docs AGENTS.md
crates`) included Item 2's two files, so a faithful implementation measured `90 39` over 16 files against a
declared `16 15`/14 — the tenth instance in this issue of a check a correct implementation fails. r2 rescoped both
commands to an explicit 14-path list, added `git diff --name-only -- plugin/src plugin/dist` must be empty
(`dist-sync` passes when both are edited alike, so it cannot catch a live-activation write), and corrected a
claim that the manifest header drops the pin.

**Deviations.** M2d was applied in `crates/mem-profile/src/provider_gateway.rs` rather than mem-bridge because that
is where the JSON-vs-tool prompt is chosen; the reviewer confirmed the shipped test drives that seam
(`native_complete` → `:1093`). A rustfmt-introduced trailing comma at the `:1054` call site was removed as
formatting fallout. File count is 17, not the 16 the orchestrator's dispatch said — the blueprint's file structure
was right.

**Deploy.** Engine rebuilt and restaged as `abc1dd6b0d2c1bcd` (84,331,504 B), backup
`opencode-agents-memory.pre-179-w2-20261130T2138Z`. `pid 25178` still runs the pre-W1 inode; the restart is the
owner's, and it activates both waves together — W1's salve and keys, W2's `ReqwestTransport`-preserving signature.

**Still open.** R1's decision (truncate-and-re-validate versus accept-and-mark) was not taken in either wave: W1
changed its failure mode from a discarded round to a per-item drop with a ` · N skipped` suffix, which is what
Q1/Q4 decided, but the over-long proposal itself still costs a usable item. R2 and R6 are bounded by W1's
`TRAIT_MAX_CHARS` ceiling on `steps[]`, `evidence[]` and learning-path topic/description.

### R1 closed — dissolved by measurement (2026-12-01)

**Method (READ, not inferred).** The learner's only production event sink is `mem_core::logging::log`
(`crates/mem-bridge/src/composition.rs:430-432`), which writes `~/.opencode-mem/opencode-mem.log` plus
`opencode-mem-YYYY-MM-DD.log` rotations. The live directory was never touched: the log and every rotation were
copied to `.tmp/scratch/` and the copies were grepped for `profile.learning_items_dropped`, with each event's
`dropped[]` array aggregated by `(field, rule)`.

**Result.** Two events exist, both 2026-12-01, both on the native arm:

| ts (+07:00) | session | accepted | dropped |
|---|---|---|---|
| 16:08:28 | `ses_dcf45ce6…` | 8 | 9 |
| 16:31:45 | `ses_dcf1cf64…` | 2 | 3 |

Rules that fired, across every retained log:

| field | rule | count |
|---|---|---|
| `preferences.confidence` | `out_of_range` | 8 |
| `preferences.evidence` | `not_array` | 3 |
| `workflows.steps` | `not_array` | 1 |
| any | `too_long` | **0** |

**Decision: R1 is not built.** The splitter design (sentence-boundary split, `TRAIT_MAX_CHARS` hard cut,
`TRAIT_MIN_CHARS` floor, a `userProfile*` cap defaulting to 4, replace-the-last-part past the cap, rejoin on
render) repairs exactly the `too_long` rule, which has fired zero times in any retained log. Every observed drop
is a shape fault — a confidence outside `0.0..=1.0` (`USER_PROFILE_LLM_CONFIDENCE_MAX`, `validation.rs:30`, with
the prompt asking 0.3-0.5 and the schema declaring `minimum: 0, maximum: 1`) or a scalar where the schema declares
an array. A string splitter cannot repair either. Per the repo workflow this is the *neither* outcome: a
measurement that dissolves the work, closed as measurement rather than as a deliverable.

**What the measurement surfaced instead.** The salve suppresses the external-provider fallback for the native
arm's partially-invalid replies. `learning_service.rs` calls `external_complete` at two sites only — `:419`
(native transport fault) and `:443` (`parse_analysis` returning `Payload`) — while `dropped` (`:456`) is consumed
solely by the event at `:463-480` and a count at `:515`, never by a fallback decision. Before W1 the same reply
raised `ProfileError::Payload` and the external arm ran; after W1 the round merges the survivors and ends. The
external arm is not free (154–220 s on the production body), so the policy is a trade-off rather than a fix:
fall back only when `accepted == 0`, fall back when drops exceed accepted, or keep the salve and accept the loss.
All three are pinnable with a fake gateway and no live model. Recorded as a `bug-pattern` memory, not as work.

**Limits.** n=2 rounds, one native model, one hour. Enough to refute "the over-long proposal dominates", not
enough to characterise the model's error rate or to price a 2× latency change. The number that would settle the
fallback question is the drop rate per round over a day of ticks.


# 175 — the profile learner is a singleton, so it can only ever analyze one identity

Status: **done** — landed in `51f276a` (2026-11-30), with the 178 U1 contract flip in the same commit. Ruling (2026-11-28, grilling): multi-identity in scope; the learner is
**one** object whose round takes the identity per call, and the tick runs one round per identity the
ledger reports. See §Rulings. 174 (the column) gates the wiring.
Filed: 2026-11-28, with 174/176/177. No code changed.

## The defect

There is exactly one learner. `build_profile_learning` returns one `ProfileLearning` holding one
round and one `user_id` (`crates/mem-bridge/src/profile_learning.rs:338-386`), stored once at
`ComposedRuntime.learning` (`crates/mem-bridge/src/composition.rs:376-390,413`) and driven by one tick
(`crates/mem-bridge/src/engine.rs:1548-1575`). The round fetches and writes the profile under
`self.user_id` (`crates/mem-profile/src/learning_service.rs:360,450,478-486`).

After 174, the ledger can filter by identity — but a single learner still runs every round as the
launch-cwd identity. The due path cannot route: `arm` is keyed by `session_id` alone
(`profile_learning.rs:232-235`), and `run_due` explicitly drops it —
`for (_session_id, jobs) in due` (`profile_learning.rs:256`). So an identity-scoped select on a
singleton learner would starve every identity except the one it was built for.

The record seam already knows the answer and throws it away: `record` receives the capture's
`session_id` (`profile_learning.rs:171-226`) but never associates a session with an identity.

## Impact

With 174 alone: prompts from identity B are either filtered out forever (if the filter is applied to
the singleton, whose identity is A) or still pooled into A (if not). Either way the multi-identity host
`identity.rs:7-10` describes is not served. On a genuinely single-identity store this is a no-op — the
defect is latent until a second identity exists.

## Rulings (2026-11-28, owner, grilling)

- **Multi-identity in scope** (174 §Rulings); the live store already carries two.
- **Chosen mechanism (C), not A or B.** The round already ignores the due session and selects the
  global unanalyzed set, so the ledger — not the session — is the authoritative source of which
  identities have work. `LearningRound::run(now, user_id)` takes the identity per call (the stored
  field is used only for the profile get/write at six sites); `ProfileLearning::run_due` asks the
  ledger for `DISTINCT user_id WHERE user_learning_captured = 0` and runs one round per identity. One
  learner object, no registry, no `session → identity` map, no composition-time knowledge, and it
  dedupes to one round per identity even when several sessions arm.
- **A rejected:** a registry needs dynamic construction and lifecycle because identities arrive with
  captures, for no capability C lacks. **B rejected:** sessions are not tagged with identity, and the
  round does not process per-session, so B reintroduces the session→directory→identity lookup the
  ledger already answers.

## Options (historical — superseded by C above)

**A — one learner per identity, built lazily on first `record`.** A registry
`HashMap<String, Arc<ProfileLearning>>` (or `Arc<Mutex<…>>`) on the runtime; each learner owns its own
round and `IdleScheduler`. `arm` records `session_id → identity` so `run_due` can be driven per
learner. Invariant: identity is a constructor input, never re-derived mid-round.

**B — one learner, identity resolved per due session at round start.** Cheaper, but identity is not on
the scheduler's due tuple today, so it must be threaded through `arm`/`run_due` anyway — and a
mid-round identity decision is the same seam that produced this bug.

**Discriminating measurement.** Record one prompt under identity A and one under B; arm both so they
fall due in the same tick. Each profile's `total_prompts_analyzed` must reflect **only** its own
prompt, and both rounds must report `Completed`. Under A two learners run their own rounds. Under B,
or the current singleton, one profile absorbs both or the second identity never runs — the assertion
reds.

## Acceptance criteria

1. `ComposedRuntime` exposes the learner registry (or the chosen per-identity equivalent), and the tick
   drives every due identity, not one.
2. The tick runs one round per identity with unanalyzed prompts: `run_due` enumerates
   `DISTINCT user_id` from the ledger (after 174's column) and calls `run(now, user_id)` for each; the
   round no longer stores a `user_id`. No `session → identity` association is required or added.
3. The two-identity-same-tick test above exists and is non-vacuous: **drop the per-identity enumeration
   (run the single stored identity, or pass one identity for all rows) and the second identity's prompt
   is either never analysed or attributed to the first, and the test reds.** State that in the test
   comment.
4. Single-identity behaviour is unchanged: `test_composition_passes_an_explicit_identity`
   (`crates/mem-bridge/tests/profile_learning_wiring.rs:605`) and
   `test_unknown_identity_builds_no_learner` (`:543`) stay green (adjust signatures only as 174 forces).
5. `test_learning_canary_never_enters_any_log_channel` (`profile_learning_wiring.rs:772`) stays green:
   no prompt text or identity-bearing id enters a log channel, including the new per-identity events.
6. Executable scope is named targets only: `cargo test -p mem-bridge --test profile_learning_wiring` (whole target after `-- --list`, plus exact filters), `cargo test -p mem-profile --test learning_round`, `cargo test -p mem-profile --test user_prompt_identity`, and `cargo test -p mem-profile --lib idle_scheduler::tests::test_second_idle_keeps_one_pending_arm_per_session -- --exact`. 175 claims no workspace pass. Test isolation and Git safety are in issue 178 (`.scratch/rust-port/issues/178-test-isolation-and-git-safety.md`); 175 Cargo runs wait on it.

## Inverted world — what would close this as "not a defect"

The engine is provably single-identity: `identity.rs:7-10`'s "two identities" sentence is struck and a
gate asserts one identity per process (`resolve_user_id_with` constant across all call sites and
directories). Neither holds today; `user_email_override` and per-directory resolution both break it.

## Dependencies

174 (the ledger must carry identity before a round can be scoped to one).

## Out of scope

Redesigning the idle scheduler; per-project profiles; the web surface's own identity resolution.

## Comments

- 2026-11-28 — filed from the learner review. `needs-info`: the registry shape (A/B) and whether
  multi-identity is in scope are the owner's ruling, and 174 gates it. Read-only evidence; no live
  store touched.
- 2026-11-28 — grilling chose mechanism C (parameterized round + `DISTINCT user_id` enumeration), not
  A or B. `ready-for-agent`; the residual (baked-in `user_id` at `learning_service.rs:199,217-228`)
  is removed by moving it to the `run` argument.
- 2026-11-29 — split from 175 after the r17 Plan Gate rejection (`ses_dd95d875fffePilJD3ZHeaHjHR`). The seven isolation and git-safety items moved to issue 178 by owner decision; 175 keeps the feature tests and four named executables. Later revisions: r18 rejected (`ses_dd935050dffeQIUlQB0L3GAhq0`), r19 rejected (`ses_dd92163c3ffesCA0sMOu0OqVpV`), r20 rejected (`ses_dd90f5483ffeBEzealgD8jetbf`), and r21 (`ses_dd8ed443bffe3yq8tz3u6XVcra`) returned one blocking item in issue 178, not 175. Issue 178 edits are drafted under `.tmp/drafts/` because `.scratch/rust-port/issues/` edit permission is denied. Blueprint r21 is at `.tmp/blueprints/blueprint-20261129-1130-175-profile-learner-multi-identity-r21.md`.
- 2026-11-30 — shipped in `51f276a` (pushed `da3a05c..51f276a`, 17 files, +921/−266, tree clean). Code-reviewer `ses_dd7148e45ffeNwJU4nqMEtxiWi` APPROVED the sealed candidate (`20b58203…`) after a full step-9 replay; my independent re-run of `cargo test -p mem-profile -p mem-bridge` exits 0 across 110 test binaries. Merged with 178's U1 contract flip in the same commit because the contract asserted U1 ABSENT — 175 alone reds `scripts/check-test-isolation.sh`. Post-merge: isolation default PASS, `--self-test` 23/23.
- 2026-11-30 — replay-plan row 9c-M1swap corrected at merge (review-3 F-1): expected text was `:1587:5`, `left: [(a,alpha),(a,beta)]`; the observed result is `:1591:5`, `left: [(a,beta),(b,alpha)]`, which is what blueprint r21 line 109 predicts under the a↔b writer-key swap. Transcription error in the plan table, not a run gap; the RED kind (exit 101, exact tuple assertion) was correct. F-2's line pins differ for M1swap/M2/M4/M6 for the same reason — assertion text is the contract, the pins were stale.
- 2026-11-30 — post-merge gate on `51f276a` is green: workspace `cargo test --workspace` `WS_EXIT=0` (345 `test result: ok` lines, doc-tests included, 0 `FAILED`), `cargo fmt --all --check` rc 0, both clippy gates rc 0, isolation `PASS`, `--self-test` 23/23 (`SELFTEST PASS`). Not proved: `--ignored` suites, `scripts/test-pre-commit.sh` and the hook's 20 cases, an exhaustive mutant set.

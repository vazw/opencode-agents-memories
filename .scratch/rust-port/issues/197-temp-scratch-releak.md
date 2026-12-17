# 197 — test scratch re-leak in /tmp: dead-pid sweeps and shard-consolidation forced removal

Status: done — 2026-12-17 — dead-pid sweeps for mem-web/mem-core/mem-facts/root temp families and recursive forced removal for shard-consolidation fixtures landed; see ## Wave record

Filed: 2026-12-17, out of the owner request "fix it then" and the /tmp cleanup measurement.

## The defect

Measured at HEAD `04aaf7f` (clean tree, main): every crate/suite below creates unique PID-bearing temp
directories under `std::env::temp_dir()` and leaves them behind. Only `mem-store` (`mem-store-w12-*`)
and `mem-profile` (`mem-profile-w31-*`) already carry the issue-154/158 one-time dead-PID sweep.

Per-run measurement (fresh private `TMPDIR`, `RUSTC_WRAPPER= SCCACHE_DISABLE=1`, `cargo test ... --no-fail-fast`;
dirs are top-level leftovers after one run):

| Suite | Leftovers | Prefixes |
| --- | --- | --- |
| `cargo test -p mem-web` | 758 dirs / 36 MB | 691 `opencode-mem-web-test-stats-logs-*`, 64 other `opencode-mem-web-test-*`, 3 `mem-web-stat-guard-*` (lib unit tests) |
| `cargo test -p mem-core` | 182 dirs / 6 MB | all `opencode-mem-test-*`: 47 `resolution-home`, 47 `resolution-project`, 88 other labels |
| `cargo test -p mem-ai` | 0 | no change needed; shares `opencode-mem-test-*` and cleans up |
| `cargo test -p mem-facts` | 18 dirs / 3 MB | 12 `mem-facts-w71-<pid>-<counter>` (`facts_store.rs`), 6 `mem-facts-w71-purge-*` (`purge.rs`) |
| `cargo test -p mem-store` | 300 dirs | all `mem-store-w12-*`; zero non-`w12` leftovers; existing 900 s sweep rail, no change |
| `cargo test -p mem-profile` | 18 dirs / 5 MB | all `mem-profile-w31-*`; existing 900 s sweep rail, no change |
| `cargo test --test shard_consolidation` | 31 dirs / 16 MB | 29 `shard-consolidation-*` + 2 `.tmp*` (turso-owned) |
| `cargo test --tests --no-fail-fast` (root package) | 132 dirs / 43 MB | 66 project dirs: `root-w51-*` 7, `root-drain-*` 2, `reap-cli-*` 12, `startup-inert-*` 4, `vault-port-*` 7, `shard-consolidation-*` 29, `opencode-mem-smoke-*` 4, `mem-roundtrip-*` 1; plus 65 `.tmp*` turso dirs and 1 `node-compile-cache` |
| `plugin` (`node --test tests/*.test.mjs`) | 0 dirs | harness already uses one exit-hook run root (`plugin/tests/harness/bridge.mjs:59-75`); no change |

Root causes (re-derived at HEAD `04aaf7f`):

- `mem-web` `temp_dir_unique` (`crates/mem-web/tests/common/mod.rs:364`) and `throwaway_log_dir`
  (`crates/mem-web/tests/common/mod.rs:167`, 41 call sites; 42 `throwaway_log_dir()` matches including
  the definition) returned bare `PathBuf`s; the sweep did not exist, so all 755 integration-test dirs
  and 3 `pin_root` unit-test dirs (`crates/mem-web/src/api/store_adapter.rs:1810`, three callers at
  `:1871`, `:1912`, `:1941`) persisted forever.
- `mem-core` `unique_temp_dir` (`crates/mem-core/tests/common/mod.rs:17`, 44 call sites) and `mem-ai`
  privacy `unique_temp_dir` (`crates/mem-ai/tests/privacy/common/mod.rs:22`) share
  `opencode-mem-test-*` (`{label}-{pid}-{counter}`); no sweep existed. `mem-ai` measured clean.
- `mem-facts` had two local `store_config` helpers (`crates/mem-facts/tests/facts_store.rs:23`,
  `crates/mem-facts/tests/purge.rs:19`) creating PID-bearing dirs with no cleanup.
- Root helpers returned bare `PathBuf`s and had no cleanup: `tests/engine_shutdown.rs:38`,
  `tests/engine_startup_drain.rs:51`, `tests/reap_cli.rs:32` + `:43`, `tests/startup_inert_keys.rs:12`,
  `tests/vault_port.rs:26`, `tests/workspace_smoke.rs` (`run_mcp_mode` at `:52`, temp expression at
  `:57`; `scratch_dir` at `:107`), `tests/stats_signature_roundtrip.rs:55`.
- `tests/shard_consolidation.rs` (helper `unique_temp_dir` at `:32`) called cleanup at 93 sites
  (`let _ = std::fs::remove_dir_all(...)`: 81 `&parent`, 6 `&t.parent`, 1 each `&crash_parent`,
  `&no_journal_parent`, `&outside`, `&parent2`, `&scratch`, `parent.join("recovery")`), but every
  leaked fixture contains nested read-only directories (mode `0500`, e.g.
  `recovery/consolidation-*/data`) and files mode `0400`; `remove_dir_all` failed silently on the
  unwritable nested tree, leaking 29/29 named dirs per run. One fixture parent
  (`test_capacity_and_registry_counts`, `unique_temp_dir("merge-capacity")`) had no cleanup site at
  all and was added during the wave.
- `mem-web` lib unit tests `pin_root` (`crates/mem-web/src/api/store_adapter.rs:1810`) created 3
  `mem-web-stat-guard-*` dirs with no Drop cleanup.

## What changed

| File / symbol | Change |
| --- | --- |
| `crates/mem-web/src/api/store_adapter.rs` (`PinRoot`, `pin_root`) | `pin_root` returns a private `PinRoot(PathBuf)` with `Deref<Target = Path>`, `AsRef<Path>`, and `Drop` removing the tree; `use std::ops::Deref;` added in `mod tests`; new test `pin_root_guard_removes_directory_on_drop` with independent test-side `Cleanup` guard past the assertion |
| `crates/mem-web/tests/common/mod.rs` (`SWEEP_MIN_AGE`, `SWEPT`, `dead_pid_from_name`, `sweep_dead_pid_dirs`, `sweep_once`) | Dead-PID sweep for `opencode-mem-web-test-` (3 numeric tails, pid 3rd from right, non-empty label, `SystemProcessProbe`, 900 s age rail, `symlink_metadata().is_dir()`, `Once`); `temp_dir_unique` calls `sweep_once()` first; `TempDir`/`throwaway_log_dir` signatures unchanged |
| `crates/mem-web/tests/temp_hygiene.rs` | New `#![cfg(target_os = "linux")]` binary; sole test `test_web_sweep_removes_old_dead_pid_and_keeps_guarded_cases`; early-returns on `ProcObservability::current() != ProcFs` |
| `crates/mem-core/tests/common/mod.rs` (`mod sweep`, `sweep_once`) | `#[cfg(target_os = "linux")]` std-only sweep for `opencode-mem-test-` (2 numeric tails, pid 2nd from right, non-empty label): local fail-closed `/proc` `pid_is_alive`, `owned_by_current_user` uid filter, `symlink_metadata().is_dir()`, 900 s rail, `Once`; module-root adapters on Linux and `#[cfg(not(target_os = "linux"))] fn sweep_once() {}`; `unique_temp_dir` calls it |
| `crates/mem-core/tests/temp_hygiene.rs` | New Linux-only binary; sole test `test_core_sweep_removes_old_dead_pid_and_keeps_guarded_cases`; early-returns with `eprintln!` when `/proc` is absent or `/proc/1` metadata errors |
| `crates/mem-facts/tests/common/mod.rs` | New `mem-facts-w71-` sweep (2 tails, pid 2nd from right, empty label allowed for the `facts_store` shape, `SystemProcessProbe`, 900 s rail, `Once`) |
| `crates/mem-facts/tests/facts_store.rs`, `crates/mem-facts/tests/purge.rs` | `mod common;`; `common::sweep_once();` at the top of each `store_config` |
| `crates/mem-facts/tests/temp_hygiene.rs` | New Linux-only binary; sole test `test_facts_sweep_removes_old_dead_pid_and_keeps_guarded_cases`; early-returns on `ProcObservability::current() != ProcFs` |
| `tests/common/mod.rs` (`NAMESPACES`, `dead_pid_from_name`, `sweep_dead_pid_dirs`, `sweep_once`) | Root-package sweep with seven descriptors: 2-tail/pid 2nd from right for `root-w51-`, `root-drain-`, `reap-cli-`, `startup-inert-`, `vault-port-`, `opencode-mem-smoke-`; 3-tail/pid 3rd from right for `mem-roundtrip-`; `SystemProcessProbe`, 900 s rail, `Once` |
| `tests/engine_shutdown.rs`, `tests/engine_startup_drain.rs`, `tests/reap_cli.rs`, `tests/startup_inert_keys.rs`, `tests/vault_port.rs`, `tests/workspace_smoke.rs` (`run_mcp_mode` + `scratch_dir`), `tests/stats_signature_roundtrip.rs` | `mod common;`; `common::sweep_once();` at the top of each temp helper (`reap_cli::scratch_home` routes through `temp_dir`) |
| `tests/temp_hygiene.rs` | New Linux-only binary; sole test `test_root_sweep_removes_old_dead_pid_and_keeps_guarded_cases`; early-returns on `ProcObservability::current() != ProcFs` |
| `tests/shard_consolidation.rs` (`force_remove_dir_all`) | Recursive `#[cfg(unix)]` `make_writable` (dirs `0700`) before `remove_dir_all`; all 93 existing `let _ = std::fs::remove_dir_all(...)` sites replaced (recovery site becomes `&parent.join("recovery")`); added missing cleanup for the `merge-capacity` parent in `test_capacity_and_registry_counts`; two `remove_dir_all(&t.root).expect("drop original")` sites untouched; new `#[cfg(unix)]` test `test_force_remove_dir_all_removes_read_only_tree` with independent test-side `Cleanup` guard |

No production source behavior changes; no new dependencies; no `mem-store` edge added to `mem-core`.

## Ceilings accepted

- 900 s age rail: any run leaves only its own last-900 s residue; a SIGKILLed run's dirs are swept by
  the next over-age run. Rail outlives every bounded child wait in the owning suites.
- Off-Linux: every new sweep is a no-op (`mem-web` / `mem-facts` / root use `SystemProcessProbe`
  which answers alive without procfs; `mem-core`'s sweep is `#[cfg(target_os = "linux")]` and its
  module-root `sweep_once` is an empty no-op elsewhere).
- Linux host without usable `/proc` (hidden, EACCES, hidepid): `mem-web` / `mem-facts` / root hygiene
  tests early-return on `ProcObservability::current() != ProcFs` with an `eprintln!` and the sweep is
  a no-op, so residue stays until an observable-`/proc` run; `mem-core`'s local fail-closed `/proc`
  probe answers alive for every pid when `/proc` is absent or metadata errors other than
  `ErrorKind::NotFound`, and treats `NotFound` as confirmed absence only when `/proc/1` metadata
  errors, so under hidepid/EACCES the sweep is a no-op and leaves residue until an
  observable-`/proc` run; its hygiene test early-returns with an `eprintln!` in the same condition.
  `mem-core`'s owner-uid filter compares the candidate's `symlink_metadata().uid()` against the
  current uid from `/proc/self` metadata; foreign-owner dirs are skipped (defense-in-depth, not
  root-testable).
- `mem-ai` shares `opencode-mem-test-*` and relies on its own cleanups plus the mem-core sweep.
- `mem-store` and `mem-profile` keep their existing issue-154/158 rails; `mem-bridge` keeps its 5
  process-lifetime dirs ceiling from issue 158; `plugin` measured zero leaks.
- Turso-owned `.tmpXXXXXX` dirs (65 per full root run, each containing `tursodb-temp.db`) carry no
  PID or namespace prefix and are not swept.

## Follow-ups

- `kl-suite-*` has no repository provenance (grep over repo/scripts/plugin/crates/tests/src and git
  history returns no hits) and `/tmp/opencode` is empty; recorded as an unowned follow-up, not swept.
- Turso `.tmpXXXXXX` dirs (65 per full `cargo test --tests` root run, `tursodb-temp.db` inside) are
  library-owned and remain an accepted ceiling/follow-up.
- `Once` per test binary is prior-art shape and not black-box testable (repeated scans give the same
  filesystem result); pinned by code review.
- `mem-core` hidepid/EACCES and `/proc`-absent branches and the owner-uid filter are `testable: no`
  (cannot mount hidepid or induce foreign ownership without root/namespace); pinned by code review
  and the documented no-op ceiling.

## Wave record

Closed 2026-12-17 by blueprint `20261217-1111-issue197-temp-scratch-releak-r5` (sha256
`4b80795ba452`, SYS-APPROVED 2026-12-17T11:15Z), implemented on HEAD `04aaf7f` (local unpushed
commit).

RED→GREEN results:

- Step 2: `pin_root_guard_removes_directory_on_drop` RED (assertion failed: `pin_root guard removes
  the tree on drop`; RED probe printed `RED-CLEAN`, 0 `mem-web-stat-guard-*` dirs) → GREEN after
  `PinRoot`; removing `impl Drop for PinRoot` failed the test with `RED-CLEAN` again.
- Step 3: `test_web_sweep_removes_old_dead_pid_and_keeps_guarded_cases` RED (`dead pid + over-age
  mtime not swept`) → GREEN after sweep in `crates/mem-web/tests/common/mod.rs`; 7/7 mutants killed
  (`no-sweep`, `no-liveness`, `age-zero`, `no-prefix`, `shape-lenient`, `leftmost-pid`,
  `symlink-follow`).
- Step 4: `test_core_sweep_removes_old_dead_pid_and_keeps_guarded_cases` RED (same message) → GREEN
  after std-only sweep; 10/10 mutants killed (`no-sweep`, `no-liveness`, `liveness-true`,
  `liveness-false`, `proc1-inverted`, `age-zero`, `no-prefix`, `shape-lenient`, `leftmost-pid`,
  `symlink-follow`).
- Step 5: `test_facts_sweep_removes_old_dead_pid_and_keeps_guarded_cases` RED (`empty-label store
  shape + dead pid + over-age mtime not swept`) → GREEN after stub replaced by rails; 9/9 rail
  mutants killed (`no-sweep`, `no-liveness`, `age-zero`, `no-prefix`, `allow-empty-label-false`,
  `wrong-tail-arity`, `shape-lenient`, `leftmost-pid`, `symlink-follow`) plus 2/2 wiring mutants
  (`facts_store`, `purge` each `WIRING-LEAK` when `common::sweep_once();` removed).
- Step 6: `test_force_remove_dir_all_removes_read_only_tree` RED (compile error `E0425: cannot find
  function force_remove_dir_all`) → GREEN after helper and 93-site replacement; 3/3 mutants killed
  (plain `remove_dir_all`, top-level-only chmod, reverting the `run_snapshot` fixture cleanup site in
  `test_bookkeeping_retaken_last_settles` to plain `remove_dir_all` → `SHARD-LEAK` 1 on the full probe).
- Step 7: `test_root_sweep_removes_old_dead_pid_and_keeps_guarded_cases` RED (`root-w51- dead pid +
  over-age mtime not swept (prefix descriptor missing or wrong)`) → GREEN after seven-descriptor
  sweep and wiring of eight helpers; 9/9 rail mutants killed (`no-sweep`, `no-liveness`, `age-zero`,
  `missing-mem-roundtrip`, `missing-smoke`, `foreign-prefix`, `leftmost-pid`, `wrong-3-tail-arity`,
  `symlink-follow`) plus 7/7 target wiring mutants (`engine_shutdown`, `engine_startup_drain`,
  `reap_cli`, `startup_inert_keys`, `vault_port`, `workspace_smoke`, `stats_signature_roundtrip` each
  `WIRING-LEAK` when `common::sweep_once();` removed).

Probe measurements (fresh private `TMPDIR` under `.tmp/scratch/probe197.*`,
`RUSTC_WRAPPER= SCCACHE_DISABLE=1`, `set -euo pipefail`):

- Step 3 mem-web (`cargo test -p mem-web --no-fail-fast`, seeded over-age
  `opencode-mem-web-test-hygiene-old-<dead>-0-0`): `SEED-SWEPT`, `(no uncovered names)`, 755 young
  `opencode-mem-web-test` dirs (TOTAL=755; baseline 758 minus 3 `mem-web-stat-guard-*` now
  removed on drop), `STATGUARD=0`; 58 `test result: ok`, 0 failed.
- Step 4 mem-core (`cargo test -p mem-core --no-fail-fast`, seeded over-age
  `opencode-mem-test-hygiene-old-<dead>-0`): `SEED-SWEPT`, `(no uncovered names)`, 182 young
  `opencode-mem-test` dirs (TOTAL=182); 36 `test result: ok`, 0 failed.
- Step 5 mem-facts (`cargo test -p mem-facts --no-fail-fast`, seeded over-age
  `mem-facts-w71-<dead>-0`): `SEED-SWEPT`, `(no uncovered names)`, 18 young `mem-facts-w71` dirs
  (TOTAL=18); 5 `test result: ok`, 0 failed; per-target probes printed `SEED-SWEPT-facts_store` and
  `SEED-SWEPT-purge`.
- Step 6 shard_consolidation (`cargo test --offline --locked --test shard_consolidation
  --no-fail-fast -- --test-threads=1`): `SHARD-CLEAN`, 65 passed, 0 failed; only 2 `.tmp*` turso
  dirs remained (TOTAL=2); the pre-fix baseline had 29 `shard-consolidation-*` + 2 `.tmp*`.
- Step 7 root (`cargo test --tests --no-fail-fast`, seeded all seven prefixes): `SEEDS-SWEPT`,
  `(no uncovered names)`, 32 `test result: ok`, 0 failed; family summary: 65 `.tmp*(turso-temp)`,
  1 `node-compile-cache`, 37 covered-prefix young dirs (`mem-roundtrip` 1, `opencode-mem-smoke` 4,
  `reap-cli` 12, `root-drain` 2, `root-w51` 7, `startup-inert` 4, `vault-port` 7), TOTAL=103,
  zero `shard-consolidation-*`; all seven per-target probes printed `SEED-SWEPT <target>`. Final
  re-runs after `cargo fmt` and clippy produced identical counts (WEB 755/0 stat-guard/58 ok,
  CORE 182/36 ok, FACTS 18/5 ok, SHARD-CLEAN 2 `.tmp*`/65 passed, ROOT 103/32 ok).

Commands (pinned form):

- `cargo test -p mem-web --lib pin_root_guard_removes_directory_on_drop`
- `cargo test -p mem-web --test temp_hygiene`
- `cargo test -p mem-web --no-fail-fast` (private `TMPDIR`)
- `cargo test -p mem-core --test temp_hygiene`
- `cargo test -p mem-core --no-fail-fast` (private `TMPDIR`)
- `cargo test -p mem-facts --test temp_hygiene`
- `cargo test -p mem-facts --test facts_store` / `--test purge` / `--no-fail-fast` (private `TMPDIR`)
- `cargo test --offline --locked --test shard_consolidation test_force_remove_dir_all_removes_read_only_tree -- --exact --nocapture --test-threads=1`
- `cargo test --offline --locked --test shard_consolidation --no-fail-fast -- --test-threads=1` (private `TMPDIR`)
- `cargo test --test temp_hygiene`
- `cargo test --test <target>` for each of the seven wired root targets (private `TMPDIR`)
- `cargo test --tests --no-fail-fast` (private `TMPDIR`)

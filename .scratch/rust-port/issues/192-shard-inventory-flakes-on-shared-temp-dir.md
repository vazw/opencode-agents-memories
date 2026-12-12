# 192 — `shard_inventory` flakes on a fixed temp directory

Status: done — 2026-12-13 — 902d706 — a test-isolation defect, pre-existing, the residual of the 191 sweep, found by that wave's concurrency corroboration.
Filed: 2026-12-12 from the 191 wave (`20261211-1852-issues190-191-test-isolation-r4`, handoff-1 and review-1), which saw the failure while running two concurrent full workspace runs.

## The defect

`crates/mem-store/tests/shard_inventory.rs:188` builds its fixture directory from a **fixed** name:

```rust
let live = std::env::temp_dir().join("mem-inv-live-0x92-new");
let _ = std::fs::remove_dir_all(&live);
std::fs::create_dir_all(&live).expect("live dir");
```

Two processes reaching this test together share the path: one `remove_dir_all` deletes the other's `live` directory, and the following seed/assert sequence fails or passes for the wrong reason. 191 fixed three identical sites in `shard_path_migrate.rs`; this file was untouched by that commit and carries the same defect.

## Reproduction (MEASURED)

Five concurrent pairs of the single test binary red the same line in 5/5 pairs:

```sh
cd /home/opencode/Code/Personal/Rust/opencode-agents-memory
for i in 1 2 3 4 5; do
  (cargo test --offline -p mem-store --test shard_inventory >/dev/null 2>&1 &)
  (cargo test --offline -p mem-store --test shard_inventory >/dev/null 2>&1 &)
  wait
done
```

The concurrent `cargo test --workspace` pair from the 191 wave red it once as well. Alone the binary is green.

## Fix

Give the fixture a unique directory, as 191 did:

```sh
grep -n 'pub fn temp_dir' crates/mem-store/tests/common/mod.rs
```

`common::temp_dir("inv-live")` replaces the fixed join; the `remove_dir_all`/`create_dir_all` pair goes with it (`common::temp_dir` creates the directory). Keep any trailing per-test `remove_dir_all` — it then removes only this process's own directory. This file already uses the helper three times (`:281`, `:358`, `:468`), so the change is one line and needs no import.

Two other literals in the same file are **not** part of this defect and must stay as they are: `:153` `mem-inv-gone-does-not-exist-0x91` is only ever asserted absent, and `:257` `mem-inv-never-ever-0x95` is a `from_path` string, never created.

## Acceptance

`cargo test -p mem-store --test shard_inventory` green, and the same five concurrent pairs green. A fix that only renames the constant to another fixed string does not close it: the deterministic gate is `grep -cF 'std::env::temp_dir().join' crates/mem-store/tests/shard_inventory.rs` **2 → 1** (HEAD, MEASURED: `:153`, `:188`), plus `grep -cF 'common::temp_dir(' …` **3 → 4** (HEAD, MEASURED: `:281`, `:358`, `:468` already use the helper, so this file needs no new import), and a revert to a fixed name keeps the first count at 2.

## Comments

- 2026-12-13 — closed by `902d706` (`test(mem-store): give the shard-inventory live fixture a unique temp dir (issue 192)`).
- One fixed-name fixture switched: `mem-inv-live-0x92-new` → `common::temp_dir("inv-live")` in `test_resolves_migration_source_by_stored_project_path_and_by_from_hash`; the pre-create `remove_dir_all`/`create_dir_all` pair went with it (the helper creates the directory). The mid-test `remove_dir_all` at `:215` (was `:217`) stayed — it is the deleted-directory scenario, and it now removes only this process's own directory.
- Deterministic gate, MEASURED at `1b7f452` and after: `grep -cF 'std::env::temp_dir().join' crates/mem-store/tests/shard_inventory.rs` **2 → 1**; `grep -cF 'common::temp_dir(' …` **3 → 4**; `grep -cF 'mem-inv-live-0x92-new' …` **1 → 0**. Survivors `:153` (`mem-inv-gone-does-not-exist-0x91`, asserted absent) and `:257` (`mem-inv-never-ever-0x95`, a from_path string) unchanged, each still 1.
- `cargo test --offline -p mem-store --test shard_inventory`: 7 passed, 0 failed, before and after.
- Corroboration, not the gate: 5 concurrent pairs of the single test, pre-fix **5/10 invocations red** (5/5 pairs held a failure), all panicking at `:217:36`; post-fix 10/10 green, no `panicked at` line in any log.
- Scope sweep, MEASURED: 47 `std::env::temp_dir().join(` sites in 41 test files (`crates/*/tests/**` + `tests/**`); 7 fixed-literal sites; exactly **1 creator**, `:188`. The class is exhausted by this fix — no remainder issue filed. A repo-wide source guard was considered and rejected (only home is `scripts/check-test-isolation.sh`, pinned to the issue-175 page; add it there if a third site ever appears).
- Workspace gate: `cargo fmt --all --check` rc 0, both clippy gates rc 0, `cargo test --workspace` rc 0 with 371 `test result: ok` suites and 0 `FAILED`.
- Mutant kills for the deterministic gate, on scratch copies: rename-only `:188` → gate A reads 2; off-helper `format!("inv-live-{}", pid)` → A 2 / B 3; literal kept in a comment → C 1; `:153` deleted → D 0 and no survivor line. Every row discriminates.


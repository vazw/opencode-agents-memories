# 191 — `shard_path_migrate` flakes on a fixed temp directory

Status: done — 2026-12-12 — 72613f5 — a test-isolation defect, pre-existing, surfaced by a parallel `cargo test --workspace`; the test file is untouched by the issue-188 wave that found it.
Filed: 2026-12-11 from the issue-188 erase-wiring review (`20261211-1032-issue188-erase-wiring-r4`, review-1), which saw one failure in a full parallel run and confirmed the test green alone (2/2) and its binary green (3/3).

## The defect

`crates/mem-store/tests/shard_path_migrate.rs:439` builds its fixture directory from a **fixed** name:

```rust
let live = std::env::temp_dir().join("mem-pm-live-0xa5");
let _ = std::fs::remove_dir_all(&live);
std::fs::create_dir_all(&live).expect("linked dir");
```

Two processes that reach this test at the same time — two `cargo test --workspace` runs, or a workspace run overlapping a single-binary run — share that path: one `remove_dir_all` deletes the other's `live` directory, and the `create_dir_all`/`seed_shard`/assert sequence then fails or passes for the wrong reason. The name is used nowhere else in the tree, so the collision is between concurrent runs rather than between tests in one binary.

## Reproduction

```sh
# two concurrent full runs, repeatedly
for i in 1 2 3 4 5; do (cargo test --workspace >/tmp/a.$i 2>&1 &); (cargo test --workspace >/tmp/b.$i 2>&1 &); done; wait
grep -l 'test_refuses_still_linked_source_unless_explicitly_allowed' /tmp/a.* /tmp/b.*
```

Observed once in a single parallel full run on 2026-12-11 (not reproduced on demand); the failure is a claim to re-derive, not a settled rate.

## Fix

Give the fixture a unique directory, as the repo's other temp fixtures do:

```sh
grep -n 'pub fn temp_dir' crates/mem-store/tests/common/mod.rs
```

`common::temp_dir("pm-linked")` (or the equivalent used by neighbours in the same file) replaces the fixed join, and the `remove_dir_all` sweep disappears with it. Remove the manual sweep only if no test depends on a pre-cleaned path.

## Acceptance

`cargo test -p mem-store --test shard_path_migrate` stays green, and two concurrent full workspace runs no longer collide on that path. A fix that only renames the constant to another fixed string does not close it.

## Comments

- 2026-12-12 — closed by `72613f5` (`test(mem-store): give path-migrate fixtures unique temp dirs (issue 191)`).
- Three fixed-name fixtures switched to `common::temp_dir(...)`: `mem-pm-live-0xa5` → `pm-live` (`test_refuses_still_linked_source_unless_explicitly_allowed`), `mem-pm-same-0xa9` → `pm-same` (`test_same_hash_source_is_noop_success`), `mem-pm-escape-0xaa` → `pm-escape` (`test_recovery_rejects_journal_paths_outside_storage`). The pre-create `remove_dir_all`/`create_dir_all` pairs went with them (the helper creates the directory); the trailing per-test `remove_dir_all` calls stayed — they now remove only this process's own unique directory.
- Deterministic gate, MEASURED: `grep -cF 'std::env::temp_dir().join' crates/mem-store/tests/shard_path_migrate.rs` **7 → 4**, survivors are the four must-not-exist literals (`:199`, `:1179`, `:1304`, `:1349`, unchanged); `grep -c 'let \(live\|outside_dir\) = common::temp_dir(' …` **1 → 4**; `test_temp_dir_is_unique_per_call` green.
- `cargo test --offline -p mem-store --test shard_path_migrate`: 16 passed, 0 failed (15 baseline + the uniqueness test); workspace run: all 371 suites `0 failed`.
- Corroboration, not the gate: direct race probe — the `shard_path_migrate` binary run as 5 concurrent pairs: 10/10 green (16 passed each). The concurrent workspace pair also red one test in a *different* file, `shard_inventory.rs:217`, whose `:188` fixture still uses the fixed name `mem-inv-live-0x92-new` with a sweeping `remove_dir_all`; reproduced 5/5 concurrent pairs at that same line. Pre-existing and outside this wave (that file is untouched by `72613f5`); a residual of this same defect class, needing its own issue.

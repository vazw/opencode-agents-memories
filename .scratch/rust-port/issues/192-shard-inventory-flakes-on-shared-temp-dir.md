# 192 — `shard_inventory` flakes on a fixed temp directory

Status: ready-for-agent — 2026-12-12 — a test-isolation defect, pre-existing, the same class as 191, found by the 191 wave's concurrency corroboration. Not a measurement result.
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


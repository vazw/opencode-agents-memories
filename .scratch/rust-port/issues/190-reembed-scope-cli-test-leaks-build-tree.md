# 190 — `reembed_scope_cli` leaks a build tree into `crates/mem-bridge/.tmp`

Status: done — 2026-12-12 — f407a55 — a test-isolation defect, not a measurement result. Filed from
the issue-188 measurement wave (blueprint `20261210-1904-measure-188-erase-r5`, review-3
non-blocking 4), which hit it and worked around it by using an absolute `CARGO_TARGET_DIR`.
Filed: 2026-12-10.

## The defect

`crates/mem-bridge/tests/reembed_scope_cli.rs:146-164` (`binary_path`) spawns a nested cargo build:

```rust
let status = Command::new(env!("CARGO"))
    .args(["build", "-q", "-p", "opencode-agents-memory"])
    .status()
    .expect("build the root binary");
```

The `Command` sets no `current_dir`, so the child inherits the test binary's working directory —
`crates/mem-bridge` when cargo runs an integration test — and the caller's inherited
`CARGO_TARGET_DIR`. With a **relative** target dir the build lands at
`crates/mem-bridge/<CARGO_TARGET_DIR>`, outside the repo's `.tmp/scratch` precheck.

## Reproduction (MEASURED)

```sh
cd /home/opencode/Code/Personal/Rust/opencode-agents-memory
CARGO_TARGET_DIR=.tmp/scratch/target-r3 cargo test --offline --workspace
find crates/mem-bridge/.tmp -maxdepth 3
# crates/mem-bridge/.tmp/scratch/target-r3/{debug,.rustc_info.json}
du -sh crates/mem-bridge/.tmp    # 3.8 GiB (allocated blocks) in the 188 wave
```

The 188 wave deleted it with `cargo clean --target-dir crates/mem-bridge/.tmp/scratch/target-r3`
(reported `Removed 11252 files, 4.3GiB total`) and then
`find crates/mem-bridge/.tmp -depth -delete`; the tree was clean afterwards. The two sizes are the
same directory under two accountings, not two measurements of different trees: `du -sh` sums
allocated blocks (3.8 GiB), `cargo clean` sums file lengths (4.3 GiB over 11,252 files).

## Why it is worth fixing

- `purge_cli.rs:1341-1390` already guards against this exact hazard for its own relative probe, but
  that guard cannot stop a *concurrent* `reembed_scope_cli` build from re-creating the directory.
- The workspace battery's "no leak" claim is only true for an **absolute** `CARGO_TARGET_DIR`; the
  20 G disk precheck watches root `.tmp/scratch`, not `crates/mem-bridge/.tmp`.
- A leaked tree can exhaust a small disk when the battery and the guard race.

## Fix (either is enough)

- Set `.current_dir(workspace_root())` on the `Command` at `:152`, so an inherited relative
  `CARGO_TARGET_DIR` resolves at the workspace root; or
- absolutise the inherited `CARGO_TARGET_DIR` (and `resolve_binary_path` at `:128-144`) before
  spawning, so the child never resolves it under `crates/mem-bridge`.

## Acceptance

- `CARGO_TARGET_DIR=.tmp/scratch/target-r3 cargo test --offline --workspace` leaves
  `crates/mem-bridge/.tmp` absent.
- `reembed_scope_cli` still finds and runs the root binary (the existing tests pass).
- No change to production code.

## Note for the battery

Until this is fixed, every workspace run should pass an **absolute** `CARGO_TARGET_DIR`
(`CARGO_TARGET_DIR="$PWD/.tmp/scratch/target-x"`), and the precheck should also watch
`crates/mem-bridge/.tmp`.

## Comments

- 2026-12-12 — closed by `f407a55` (`test(mem-bridge): build the root binary at the workspace root (issue 190)`).
- Fix: one pure resolver, `resolve_target_dir(Option<&OsStr>, &Path)`, absolutises the inherited value against `workspace_root()`; `build_cmd(ws, raw)` hands that resolved `PathBuf` to the child's `CARGO_TARGET_DIR`, and `resolve_binary_path(current_exe, Option<&Path>)` builds the expected path from the same value — so the child's target dir and the binary the test reads cannot disagree. `.current_dir(ws)` stays on the `Command`.
- Acceptance, MEASURED (`.tmp/progress/190-leak.log`): pre-state `test ! -e crates/mem-bridge/.tmp` → `PRE-CLEAN`; then `CARGO_TARGET_DIR=.tmp/scratch/target-r3 cargo test --offline -p mem-bridge --test reembed_scope_cli` under `bash -o pipefail` → `test result: ok. 5 passed; 0 failed` (64.38 s); then `test ! -e crates/mem-bridge/.tmp` → `NO-LEAK`.
- Pre-fix reference at `d8c8407`: same command `2 passed` and `crates/mem-bridge/.tmp/scratch/target-r3/` created (3.9 GiB).
- Wave gate, MEASURED: `cargo fmt --all --check` silent; both clippy gates exit 0; `cargo test --offline --workspace` exit 0 — 371 suite results, all `0 failed`, 3024 passed; `test ! -e crates/mem-bridge/.tmp` after the run.
- No production code, no `Cargo.toml`/`Cargo.lock` change.

# Test isolation and Git safety (issue 175 execution contract)

## Scope and authority

This page governs only the four executions named in §The four executables. It authorises no other test, crate, workspace or doctest run; issue 175 claims no workspace pass. The page grants no source, schema, config or toolchain change. `W8_ROOT` stays unset and `--mode=reembed-scope` is never run. The page applies issue 178 AC1's three fixes: the measured config-origin form (realpath-resolved comparison), `git cat-file blob` as the only blob read, and the lower-case `core.hookspath` key.

## Executable checks

`scripts/check-test-isolation.sh` is the executable half of this page and runs every obligation below. `scripts/check-test-isolation.sh --page <path>` checks another page. `bash scripts/check-test-isolation.sh` exits 0 only when this page satisfies all of them. Every check is fatal and prints `FAIL <check-name>: <what>`. `--self-test` re-runs the checks against mutants of this page and fails if any mutant passes. The script runs no Cargo, no test and no network, and writes only under its own `mktemp -d` plus the scratch base that holds it. A page that passes this script is stated, not proved behaviourally; 175's runs are the behavioural evidence. The script is also held to `shellcheck`: `shellcheck scripts/check-test-isolation.sh` must exit 0 with no finding at any severity, not merely at `warning` or above. `--self-test` scratch resolves to `TMPDIR` when it is set and non-empty, and otherwise to the repository's own `.tmp/scratch` (gitignored); it never falls back to `/tmp`, and a scratch base that cannot be created is a loud `FAIL selftest-env:` naming the resolved path.

## Run identity

A run is identified by its issue (175), its executor, the base commit `e1788b6`, and the canonical candidate root. The run records these before any Cargo invocation. Two runs with different roots are different runs and are never compared as if identical.

## Scratch, prefixes and symlinks

Scratch lives only under the `"$worktree/.tmp/scratch/"` prefix. An empty, `.` or `..` path component is banned. A `test -L` walk from `worktree` over every existing prefix rejects any symlink, including a dangling one, and rejects a non-directory prefix. `realpath -e` must equal the lexical path. Output files are checked separately, and `.tmp/progress` and its ledger take the same checks. A failed check aborts; scratch is never repaired in place.

## One fresh TMPDIR per Cargo invocation

After prefix validation, `run=$(mktemp -d -- "$scratch/runs/run.XXXXXXXX")`. In the command's subshell `TMPDIR="$run"`. The directory's `realpath -e` equals the lexical path, its mode is 0700, the current uid owns it, and it is empty before launch. It is never reused, even on a retry. One active Cargo job per role.

## Sandbox, loopback and host ports

A dedicated job sandbox holds the checkout/archive and toolchain read-only and only the role scratch writable. No host network or inherited socket, no live service or config mount. `readlink /proc/self/ns/net` must differ from the delegated host namespace before the first Cargo invocation. `ip -brief link` shows only a down `lo`; `ip route show table all` and `ip -6 route show table all` show no routes. No inherited listener or proxy descriptor and no host IPC path usable as a proxy. A host listener is not a safety control, so no target may bind or reach a host or loopback listener, and any target that needs one is OMITTED-UNSAFE (`mem-bridge/provider_connectivity_measurement` with `127.0.0.1:40999` is the named case). When isolation cannot be established, fail closed.

## Git gate G1–G4

Every clause below is labelled `MEASURED` or `READ`.

1. **G1 environment (READ).** `export GIT_CONFIG_NOSYSTEM=1`, `export GIT_CONFIG_GLOBAL="$scratch/empty.gitconfig"` (created with `: > "$scratch/empty.gitconfig"` after prefix validation), `export GIT_PAGER=cat`. Then `env -0 | tr '\0' '\n' | cut -d= -f1 | grep '^GIT_' | sort` must print exactly those three names. `git --version` must be 2.32 or later. Every `PATH` entry is absolute, nonempty, not `.`, and not under `$worktree` or `$scratch`; `realpath -e "$(command -v git)"` is outside both.
2. **G2 origins (MEASURED), a realpath-resolved comparison.** The allow-list is a set of **canonical paths**, not of literal origin strings. Measured forms: (a) in the **main checkout** at `181f6f4`, `git --no-pager config --show-origin --list | cut -f1 | sort -u` printed exactly one origin, the **relative** `file:.git/config`, and `realpath -e -- .git/config` gave the canonical `$common/config`; (b) in a **linked worktree** (`.tmp/worktrees/152-shell-liveness`) the same command printed the **absolute** `file:/…/.git/config`, resolving to the same canonical `$common/config`. The r17 string `file:../.git/config` was not observed in either form and is not written into the allow-list. The required origin comparison runs from the main checkout root before `git worktree add` and again in each role shell:

   ```sh
   common=$(git rev-parse --path-format=absolute --git-common-dir)
   canon_common=$(realpath -e -- "$common/config")
   canon_scratch=$(realpath -e -- "$scratch/empty.gitconfig")
   origins=$(git --no-pager config --show-origin --list) || { printf 'FAIL git config error\n'; exit 1; }
   printf '%s\n' "$origins" | sed '/^$/d' | cut -f1 | sort -u |
   while IFS= read -r origin; do
       case "$origin" in
           *config.worktree) printf 'FAIL config.worktree origin: %s\n' "$origin"; continue ;;
       esac
       p=${origin#file:}
       r=$(realpath -e -- "$p" 2>/dev/null) || { printf 'FAIL unreadable origin: %s\n' "$origin"; continue; }
       case "$r" in
           "$canon_common"|"$canon_scratch") ;;
           *) printf 'FAIL foreign origin: %s\n' "$origin" ;;
       esac
   done
   ```

   Empty output is a PASS. The block runs as a script or in a subshell, because its failure paths exit non-zero. A failing `git config` is never read as an empty origin list: the block captures the output before iterating and exits 1 with `FAIL git config error`, because a masked pipeline status would turn a git error into a clean PASS. An empty `$scratch/empty.gitconfig` contributes no origin line at all (MEASURED), so its canonical path is in the allow-list without appearing in the output. **`config.worktree` rule: every `config.worktree` origin is a FAIL**, because r17's path `$common/config.worktree` is not where git keeps it (`$common/worktrees/<id>/config.worktree`) and `git config --get extensions.worktreeconfig` already exits 1 here (MEASURED), so no correct allow-list entry can be written from a path r17 does not know. A relative origin therefore passes only when it resolves to `$common/config`, the measured main-checkout form.
3. **G3 (MEASURED passing on this repository's clean main checkout).** G2 and G3 run against the main repository's common directory before `git worktree add`. At `181f6f4` the origin comparison printed nothing; the item-4 regexp exited 0 with exactly one line, `file:.git/config` + TAB + `core.hookspath .githooks`; `hooks=$(git rev-parse --path-format=absolute --git-path hooks)` resolved to `<main>/.githooks`; `find "$hooks" -maxdepth 1 -type f ! -name '*.sample' -print` printed exactly `<main>/.githooks/pre-commit`; `test ! -s "$common/info/attributes"` passed; `git ls-tree -r --name-only 181f6f4` matched no `.gitattributes` or `.gitmodules`. The pair PASSes on the clean main checkout under the exception in §The .githooks exception. In a linked worktree the same pair returns the worktree-local hooks path `<worktree>/.githooks` and the same single hook file (MEASURED in `.tmp/worktrees/152-shell-liveness`).
4. **G2 key regexp (MEASURED), AC1's third fix.** r17's pattern spells `hooksPath` and returns exit 1 on this repository while `core.hookspath` is set to `.githooks` (vacuously clean). `git config` canonicalises key names to lower case, and git rejects a `(?i)` pattern with `invalid key pattern` and exit 6, so the lower-case spelling is the only non-vacuous form:

   ```sh
   git --no-pager config --show-origin --get-regexp '^(core\.(fsmonitor|hookspath|pager|attributesfile|autocrlf|eol)|diff\.external|diff\..+\.(command|textconv|cachetextconv)|filter\..+\.(clean|smudge|process|required)|include(if)?\..+|alias\..+|credential\..+|url\..+\.insteadof|protocol\..+)$'
   ```

   Exit 1 is a PASS. Exit 0 is a FAIL except in one case: the output is exactly one line whose key is `core.hookspath` with value `.githooks` and whose origin path resolves (per item 2) to `$common/config`. Any second matching line, any other value, or any other origin is a FAIL. A worktree-local `hooksPath` therefore produces a second line and fails (MEASURED). Then `git var -l` must report `GIT_PAGER=cat`, and any config or attribute path outside `$scratch` or `/dev/null` is a FAIL.
5. **G4 forms allowed after PASS only (READ).** Status `git --no-pager --no-optional-locks -c core.fsmonitor=false status --porcelain=v1`; diff `git --no-pager --no-optional-locks diff --no-ext-diff --no-textconv --binary --full-index "$BASE" -- <paths>`; blob reads `git cat-file blob "$BASE:<path>"` and no other blob form (AC1's second fix); `git ls-tree` and `git grep` in tree mode without `--textconv`; `git hash-object --no-filters`; `git archive`; `git apply` without `--index`; `git rev-parse`. A `-c` override never turns a G1–G3 FAIL into a PASS.
6. **Verdicts (READ).** PASS = G1–G3 clean with origins and names exactly as listed. FAIL = any match, extra origin, hook, attribute or `GIT_` name; then no Git command runs for that role, only the key name and origin path are recorded (never values), and it escalates. UNVERIFIED = command error, missing scratch file, unreadable hooks directory, or git older than 2.32, handled as FAIL. No config edit, unset or override may continue.

## The .githooks exception

This repository's `core.hooksPath=.githooks` is set in `$common/config` (per-clone, untracked — MEASURED: `git config --show-origin --get core.hooksPath` → `file:.git/config` + TAB + `.githooks`), and the tracked hook is `.githooks/pre-commit`.

Accepted by exact path only: in G3 the only permitted non-sample entry is the resolved path `<worktree>/.githooks/pre-commit`, and only when `core.hooksPath` is exactly `.githooks` from `$common/config`. Any other hook file, any other `core.hooksPath` value, any hook outside this repository, and any hook dispatch at all is a FAIL.

No run invokes the pre-commit hook.

git commit is not part of any 175 run.

Support for the first sentence: `.githooks/pre-commit:134` is `trap 'rm -rf "$tmp"' EXIT`, a recursive forced cleanup that runs on every exit path once the hook starts, alongside the hook's Cargo, `node --test` and `mktemp` work. A run that reaches the hook directly has failed the contract.

## Target dispositions

There is one disposition per (package, target), and a target is always written `<package>/<target>`, never by bare file name. `Disposition` and `Compile status` are kept separate columns. `COMPILE-ONLY` is the pair (Disposition `OMITTED`, Compile status `BUILT`), so the two columns are never merged.

| Package | Target | Disposition | Compile status | Reason / note |
| --- | --- | --- | --- | --- |
| mem-bridge | profile_learning_wiring | EXECUTED | BUILT | E1 |
| mem-bridge | purge_cli | OMITTED-UNSAFE | BUILT | crate `.tmp` removal, shared-scratch symlink, nested Cargo |
| mem-bridge | provider_connectivity_measurement | OMITTED-UNSAFE | BUILT | host `127.0.0.1:40999` listener |
| mem-bridge | reembed_scope_cli | OMITTED-UNSAFE | BUILT | prohibited engine mode |
| mem-core | project_scope | OMITTED-UNSAFE | BUILT | spawns `git init/config/add/commit` and shim probes; known intermittent at `project_scope.rs:367` |
| mem-profile | learning_round | EXECUTED | BUILT | E2 |
| mem-profile | user_prompt_identity | EXECUTED | BUILT | E3 |
| mem-profile | lib (U1 filter) | EXECUTED | BUILT | E4 |
| mem-store | turso_operation_lock_xproc | OMITTED-UNSAFE | BUILT | fixed `.tmp/scratch` paths and child programs |
| mem-store | maintenance_reservation_fd_holders | OMITTED-UNSAFE | BUILT | fixed `.tmp/scratch` paths and child programs |
| mem-store | search_cost_bench | OMITTED-UNSAFE | BUILT | `W8_ROOT` |
| all other targets of the 13 workspace packages | — | OMITTED | BUILT | not executed, not a pass |

`crates/mem-bridge/tests/project_scope.rs` is a **different target** from `mem-core`'s, unaudited, and carries no second disposition for the mem-core target; the unqualified name `project_scope` denotes `mem-core/project_scope` only. Each OMITTED-UNSAFE target stays unexecuted until its own isolation audit passes, and no such audit is part of 175.

## Target reconciliation

The authority is `cargo metadata --locked --no-deps --format-version 1`, run after the gate and the sandbox preflight, from the verified candidate root, and compared against the inventory carried from r17. Expected values at `e1788b6`, stated as current expectations and not as a frozen test count: 13 workspace packages (root `opencode-agents-memory` plus the 12 members `mem-ai`, `mem-bridge`, `mem-core`, `mem-embed`, `mem-episodic`, `mem-facts`, `mem-portability`, `mem-profile`, `mem-skills`, `mem-store`, `mem-vault`, `mem-web`); 317 integration targets, of which 293 are member `crates/*/tests/*.rs` and 24 are root `tests/*.rs` (per-member counts 2/70/32/15/22/2/1/36/1/57/7/48); 13 libraries (12 members plus root `src/lib.rs`); one root bin (`src/main.rs`); two examples (`crates/mem-store/examples/lock_holder.rs`, `crates/mem-web/examples/session_history_demo.rs`). Those counts were re-derived at `181f6f4` and are unchanged by the docs-only commits through `e1788b6`; any difference blocks execution. A difference in package set, canonical manifest path, target tuple `(name, kind, src_path, test)` or count blocks execution, and the check fails on drift rather than demanding those numbers forever. Tuple predicates: integration tuples have `kind == ["test"]`, `test == true`, `src_path == "$cwd/crates/<package>/tests/<target>.rs"`; the U1 lib tuple has `kind == ["lib"]`, `test == true`, `src_path == "$cwd/crates/mem-profile/src/lib.rs"`.

## The four executables

```sh
cargo test -p mem-bridge --test profile_learning_wiring
cargo test -p mem-profile --test learning_round
cargo test -p mem-profile --test user_prompt_identity
cargo test -p mem-profile --lib idle_scheduler::tests::test_second_idle_keeps_one_pending_arm_per_session -- --exact
```

The first is executed whole only after a `-- --list` review, and every focused run uses `-- --exact`. The second and third likewise list before a whole-file run. The fourth is never replaced by an unfiltered `--lib` run. At `e1788b6` the first three exist as files (`crates/mem-bridge/tests/profile_learning_wiring.rs`, `crates/mem-profile/tests/learning_round.rs`, `crates/mem-profile/tests/user_prompt_identity.rs`) and at BASE the U1 test name does not exist yet — 175 creates it. The target-files precondition is that U1 is present exactly once in `mod tests` of `crates/mem-profile/src/idle_scheduler.rs` (zero or two-plus occurrences fail), and at BASE `idle_scheduler.rs` carries only `test_debounce_is_ten_seconds`, `test_poll_due_boundary_is_inclusive` and `test_generation_guard_keeps_a_rearmed_entry`. U1's existence is proved at execution time by `cargo test -p mem-profile --lib idle_scheduler::tests::test_second_idle_keeps_one_pending_arm_per_session -- --exact --list` returning exactly one test, and by that same filter reporting one executed test or one named failure, never zero and never `ignored`.

## Harness listing

List the same target with `-- --list` in a fresh TMPDIR before any whole-target run; review the source and children of every listed test; any difference blocks the whole-target command. `--ignored`, workspace/package-wide execution, doctests and crate-wide skip lists are not allowed.

## Shared sweep rail (mem-profile)

`crates/mem-profile/tests/common/mod.rs:31-118` may sweep over-age dead-PID directories from `std::env::temp_dir()` once per process and pre-remove its own generated path, so neither profile binary may be pointed at a shared or reused TMPDIR. The fresh mode-0700 TMPDIR is exclusive to one Cargo invocation, no other binary or child shares it before the first `temp_dir()` use, and no audited build tool may create a `mem-profile-w31-*` entry there. If emptiness or exclusivity cannot be established, stop before Cargo.

## Replay subshells

Two independent `git archive` replays, `git apply` without `--index`, `git hash-object --no-filters` compared to `git rev-parse "$BASE:$wiring"`, `git rev-parse --show-toplevel` must fail inside a replay, `GIT_CEILING_DIRECTORIES="$scratch"` set **in replay subshells only** (AC3) and never in the candidate root, no inherited Git selectors, a fresh role TMPDIR per invocation, and only the listed exact filters. Blob reads remain `git cat-file blob` only.

## Lint and format commands

```sh
cargo fmt --all --check
cargo clippy --workspace --lib -- -A clippy::all -D clippy::unwrap_used -D clippy::expect_used
cargo clippy --workspace --all-targets -- -D warnings -A clippy::await_holding_lock -A clippy::assertions_on_constants -A clippy::doc_lazy_continuation
```

The first is the whole-tree format gate of the `docs/agents/testing.md` battery and `AGENTS.md` §Gates and takes no `--all-targets`. The second is verbatim `.githooks/pre-commit:198`. The third is verbatim `.githooks/pre-commit:200`.

The pre-commit hook itself has no `cargo fmt` line — it runs `rustfmt --check --color never --edition 2024 --config skip_children=true` over staged index blobs (`.githooks/pre-commit:159`) — so the `cargo fmt` line is quoted from the battery, not from the hook, and is not claimed byte-identical to any hook line. Compile and lint success is not a behavioural pass.

## Stop conditions

Any gate FAIL or UNVERIFIED, any metadata difference, any harness difference from `-- --list`, any missing scratch or isolation prerequisite, any forbidden-string appearance, any foreign origin — stop, record, escalate; no repair in place.

## Acceptance criteria coverage

AC1 → §Git gate G1–G4 + §The .githooks exception
AC2 → §Git gate G1–G4 (G4 blob line)
AC3 → §Replay subshells
AC4 → §Target dispositions
AC5 → §Target dispositions
AC6 → §The .githooks exception
AC7 → §Target reconciliation
AC8 → §Target dispositions
AC9 → §Scratch, prefixes and symlinks, §One fresh TMPDIR per Cargo invocation, §Sandbox, loopback and host ports, §Shared sweep rail (mem-profile), §Replay subshells

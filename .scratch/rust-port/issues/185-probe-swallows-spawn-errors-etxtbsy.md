# 185 — `run_git` swallows spawn errors with `.ok()?`, turning a real exec failure into "no git"

Status: **ready-for-agent** — one wave, one implementer. A swallowed-error defect in a security probe, plus the
test-harness race that exposed it.
Filed: 2026-12-08 by the review of the markdown-vault wave (`HEAD 810ac10`), from the diagnosis in
`.tmp/progress/20261208-1103-markdown-vault-r5.review-2.md` §F3 — measured, not inferred.

## What happens

`cargo test --workspace` failed once in fifty with

```
thread 'test_probe_refuses_git_executable_inside_the_untrusted_project_root'
panicked at crates/mem-core/tests/project_scope.rs:367
```

an `ETXTBSY` (errno 26, "Text file busy") from `Command::output()`, and the failure never repeats when that
test runs alone (50/50 green).

## Why it fails

Two defects, one of which is not a test problem.

1. **The harness races itself.** `crates/mem-core/tests/project_scope.rs:350-370` writes a `git` shim script and
   then executes it, and ten sibling tests in the same binary do the same. A concurrent `fork`/`exec` of a
   just-written script can straddle the write→exec boundary and lose the exec to `ETXTBSY`.
2. **The production probe swallows the error.** `crates/mem-core/src/tags/probe.rs:84` ends
   `Command::output().ok()?` — so *any* spawn failure is reported as "no git ran here", which is the same answer
   the probe gives a legitimate empty result. `probe` is the code that refuses a git executable living inside an
   untrusted project root; an exec that fails for an unrelated reason is indistinguishable from one that never
   happened.

## Why it matters

The measured symptom is a 2 % harness flake. The latent defect is that a security-sensitive probe cannot tell
"git refused" from "git failed to start". A CI machine that cannot exec for any reason gets a clean bill.

## What a fix looks like

- Distinguish `ErrorKind::NotFound` (genuinely no git) from every other spawn error; propagate the latter instead
  of mapping it to absence.
- Make the harness deterministic rather than retrying blindly: open-and-close the shim with `File::sync_all`, or
  write it to a per-test directory so the ten siblings cannot race the same inode.
- The row that matters: a spawn error that is *not* `NotFound` must not be reported as "no git".

## Reference

- `crates/mem-core/src/tags/probe.rs:84`
- `crates/mem-core/tests/project_scope.rs:350-370`, failure at `:367`
- Evidence: `.tmp/progress/20261208-1103-markdown-vault-r5.review-2.md` §F3, instrumented run at
  `.tmp/scratch/flake-diagnosis.txt`

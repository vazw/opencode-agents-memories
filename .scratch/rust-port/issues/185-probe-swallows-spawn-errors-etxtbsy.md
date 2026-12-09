# 185 — `run_git` swallows spawn errors with `.ok()?`, turning a real exec failure into "no git"

Status: **done** (2026-12-09) — harness fix shipped, production half closed as a measurement. `write_shim` now writes
the test shim from a child process (`sh -c`, sentinel `sh_quote`d) so the test binary never holds a descriptor on
`bin_dir/git`; the fork-window `ETXTBSY` is removed structurally, not narrowed. The production `Option` collapse is
**kept as deliberate upstream parity** — no caller can act on a spawn error (`project_tag_info` is infallible; the
resolver degrades to `path:`/`USER`/`anonymous`) and a `tracing::warn!` would be dropped by the target-filtered log
sink — and the `run_git`/struct docs plus `crates/mem-core/CONTEXT.md` now enumerate the five `None` sources, place
containment in `resolve_trusted_git`, and cite this issue. No production code changed.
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
   `Command::output().ok()?`, collapsing five distinct outcomes into one `None`: no `git` on `PATH`, an
   untrusted/absent candidate, a non-zero exit, a spawn that never started, and an empty stdout.

## Why it matters — and what it is not

**Correction (2026-12-09, after reading the whole module).** The containment property is *intact*. The
trusted-candidate check runs before exec (`resolve_trusted_git` canonicalizes each `PATH` candidate and skips
those inside the untrusted root), and it returns `None` at the end rather than falling back to an
uncanonicalized `git`. A spawn that fails therefore cannot cause an untrusted binary to run. The earlier
phrasing in this file — "a secure probe gives a clean bill" — overstated it: no safety check is bypassed.

What is left is a diagnosability defect, and it is real but smaller than a containment hole: the probe cannot
distinguish "no git installed" from "git could not start" from "git ran and refused", so a broken environment
reads as an ordinary empty result. Note also that `probe.rs`'s own doc comment states this collapse as
deliberate upstream parity ("any spawn/canonicalize/IO failure collapses to `None`"), so changing it is a
documented divergence and a decision, not an oversight to patch.

That reframes the wave: the harness race below is a bug; the production half is a judgement call, and "keep
parity, document the collapse" is a legitimate outcome if the cost of divergence outweighs the diagnostic gain.

## What a fix looks like — superseded (2026-12-09)

Kept for provenance only. The shipped wave (Status above) took a different route: the production collapse stays as
deliberate upstream parity, and the harness is fixed by writing the shim in a child process. Both bullets below are
rejected designs — do not implement them.

- ~~Distinguish `ErrorKind::NotFound` (genuinely no git) from every other spawn error; propagate the latter.~~
  Superseded: no caller can act on a spawn error, so the collapse is documented instead of typed.
- ~~Make the harness deterministic: `File::sync_all`, or a per-test directory.~~ Superseded and measured wrong:
  `sync_all` addresses data visibility, not `i_writecount`; `scratch()` already yields pid-unique dirs and the race
  still fired 1/50.
- The row that matters — a spawn error that is *not* `NotFound` must not be reported as "no git" — declined as a
  divergence with no consumer.

## Reference

- `crates/mem-core/src/tags/probe.rs:84`
- `crates/mem-core/tests/project_scope.rs:350-370`, failure at `:367`
- Evidence: `.tmp/progress/20261208-1103-markdown-vault-r5.review-2.md` §F3, instrumented run at
  `.tmp/scratch/flake-diagnosis.txt`

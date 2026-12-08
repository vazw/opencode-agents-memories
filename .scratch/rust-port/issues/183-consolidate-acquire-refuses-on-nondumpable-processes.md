# 183 — `consolidate-acquire` refuses 77 while any non-dumpable or file-capability process lives

Status: done — 2026-12-08 — implemented in wave `20261208-0754-consolidate-acquire-and-test-hygiene-r3`
(blueprint `e53c0a77fd98`, SYS-APPROVED): `continue` replaces the fail-closed unreadable-`fd/` arm,
`comm_is_sshd_session`/`SSHD_SESSION_COMM`/`status_is_zombie` and the census machinery are gone, the
fd-holder battery pins the new semantics (T5 still refuses a readable holder), and the graph pin test
cleans up its root. All gates green; commit lands from the review gate.
Filed: 2026-12-08 by the planning session for the shard-consolidation flake (`HEAD 8c1ca36`), from the
reproduction in `.tmp/progress/debug-shard-consolidation-flake.md` — measured, not inferred.

## The defect

`live_process_holds_fd_under` (`crates/mem-store/src/maintenance_reservation.rs:387-425`) reads an unreadable
`/proc/<pid>/fd` on a live same-uid process as **proof** of an fd holder. The arm never inspects the error
kind: EACCES and ENOENT are one branch. But `fd/` is `EACCES` by construction for non-dumpable processes —
every `prctl(PR_SET_DUMPABLE, 0)` daemon and every file-capability binary (`/bin/ping` on this host carries
`security.capability`, `cap_net_raw=ep`, so `execve` sets `dumpable=0` for the process's lifetime). Only state
`Z` and `comm == "sshd-session"` are exempted. MEASURED: one such process alive ⇒ `acquire` returns
`Err(ActiveWriter)` 100 % of the time ⇒ `--mode=consolidate-acquire` exits 77
`consolidation.acquire_writer_active` (`src/shard_consolidation.rs:5077`) for as long as it lives. Maintenance
is blocked indefinitely on any host running a ping, a privileged helper, or an SSH session — a permanent false
refusal, not a transient one.

The same arm is why `tests/shard_consolidation.rs:182` looked like a load flake: the sibling battery
`crates/mem-store/tests/maintenance_reservation_fd_holders.rs` deliberately holds live `PR_SET_DUMPABLE(0)`
children, and `FIXTURE_LOCK`/`serial_guard` are per-process mutexes that cannot serialise across two test
binaries. MEASURED 10/93 red (10.8 %) with only those two binaries running; 3/3 red with one non-dumpable
process or `/bin/ping -c 4` alive. This is not the first sighting:
`docs/evidence/consolidation-cutover-runbook.md:38-45` records H3, which shipped the `sshd-session` name
exemption for the same refusal class. The name match never generalised; the class is "unreadable", not "sshd".

## What was verified (do not redesign from first principles)

- **No heartbeat, no reclaim.** Nowhere in `src/` or `crates/*` is there a heartbeat, a refresh or an
  auto-reclaim (`maintenance_reservation.rs:20-21`); `acquire` answers `AlreadyExists` (`:509-511`) and never
  retakes. Every acquire path is therefore unaffected by how `fd/` is interpreted.
- **The retake gate, as shipped.** The only takeover is L7's atomic replace
  (`src/shard_consolidation.rs:5125-5210`), reached from `recover` only when the journal's effective phase is
  neither `Verified` nor `RolledBack` (`:5257-5259`). It is gated on a nonce match (`:5154`), a byte-equal
  re-read of the live reservation immediately before the rename (`:5197`), and a write-ahead `Retaken` record.
  It does **not** consult `holder_is_dead`, and `RETAKE_SET` does not exist in `src/` (only in
  `docs/evidence/consolidation-architecture-bodies/rev15-approved-body.md`). `holder_is_dead`
  (`maintenance_reservation.rs:545`) gates release (`src/shard_consolidation.rs:4672`) and adopt (`:4924`).
  Honest consequence, pre-existing and same-uid-bounded: a process that reads the window nonce from the 0600
  body and sets `OPENCODE_MEM_MAINTENANCE_NONCE` (`:357`) can replace a **live** holder's body at `:5257-5259`.
  No acquire or retake path reads `fd/` — `check_active_writer` (`:273`) is the sole consumer — so this change
  neither creates nor closes that hole.
- **What still fences a writer.** The operation/migration lock is probed first by `check_active_writer`
  (`:257-270`) through `read_live_lock` + `SystemProcessProbe` (`crates/mem-store/src/operation_lock.rs:103-134`,
  liveness from `/proc/<pid>` + `stat`), readable for non-dumpable processes — so a cooperating writer is
  caught whatever it sets `dumpable` to. The snapshot rehash (`src/shard_consolidation.rs:3605` baseline,
  `:3613-3615` rehash) aborts 77 when the snapshot differs from the pre-copy baseline. Settlement covers the
  installed root: `settle` (`:5566`) compares `manifest_of(storage_root)` against the verified staged manifest
  (`:5640`) and refuses 77 `post-install source edit`, journaling `RollingBack` when the phase is still
  `InstalledUnverified` (`:5644-5652`); the release gate repeats it as EV-N (`:4863`). `manifest_of` is
  M1-filtered (`M1_EXCLUDED = ["status","engine.lock"]`, `:3185`) and emits `dir`/`file <sha256>`/`link`
  entries only — no modes, no ownership.
- **The engine-lock layer does not fence a non-dumpable engine.** `check_foreign_engine_holder` refuses a live
  holder that fails the F7 argv identity test and returns `Ok` for the live F7-passing branch
  (`:241-250`). `/proc/<pid>/cmdline` stays readable for a `dumpable=0` same-uid peer (MEASURED this session on
  this host: `fd` and `environ` answer EACCES, `cmdline` reads normally), so `is_expected_live_engine`
  (`crates/mem-store/src/platform.rs:309-324`) judges a non-dumpable holder by argv and refuses only when the
  `cmdline` read errors (`:309-312`). A live, non-dumpable, F7-passing engine holding a descriptor under the
  root is **admitted today**; the fd arm was the only thing refusing it, and post-fix it no longer does.

## Residual, stated as two writer classes and two timings (accepted, not closed)

- **Class A — unreadable-fd same-uid writer with no operation or engine lock.** Not refused at acquire any
  more. Cooperating writers remain covered by the operation/migration lock; this class is non-cooperating
  (a hand-run tool that also called `prctl(PR_SET_DUMPABLE,0)`).
- **Class B — live non-dumpable F7-passing engine holding a descriptor under the root.** Admitted by the
  engine-lock layer as above. Designed against by the S1a-then-S2 ordering — acquire precedes S2, and S2 is
  host teardown driven by the wrapper's own SIGTERM/SIGKILL ladder with no custodian-originated signal
  (`rev15-approved-body.md:219-220`), so the already-live engine is stopped before the S3 baseline — and by the
  engine's **own** startup check (`crates/mem-bridge/src/engine.rs:1655-1658`, `check` → `refuse_held_exit`),
  which refuses a **new** engine while the reservation is `Held`. The fd arm was incidental protection, not the
  fence.
- **Timing (i) — descriptor already open at L4.** `rename(S → retired)` (`:4548`) keeps the inode, so that
  writer keeps writing into `recovery/consolidation-retired-<token>/`, which is never deleted: recoverable, and
  the installed root is untouched for that descriptor.
- **Timing (ii) — a writer that opens by path after L5** (`:4552`) writes into the installed root. The
  **snapshot rehash** cannot see it, but **settlement does**: any non-excluded file changed before the
  installed-root hash is caught at `:5640` (77, `RollingBack`), and again by EV-N before release (`:4863`).
  The genuinely undetected set is narrower, each case checked against the code:
  1. a write after the **last** installed-root hash in the window's life — settlement's `:5640` when the
     operator settles and never releases (the reservation then stays held, so the damage is never compared),
     or the release gate's `:4863` hash-then-unlink gap. A post-`Verified` but pre-release write is still caught
     by EV-N; post-release the window is over.
  2. a write to an **M1-excluded root path**, `<root>/status` or `<root>/engine.lock` — exact root-level match
     only (`:3185`), so `<root>/projects/status` is covered.
  3. a **bytes-preserving mode/ownership change** on installed files — `manifest_of` hashes content and kind,
     never mode or uid/gid; `mode_table_of` (`:3601`) feeds only the rollback restore (`:5526`), and EV-M
     checks custody artifacts only.
  4. a window that **never settles** — no installed-root hash exists; the reservation stays `Held`, so a new
     engine is still refused (`engine.rs:1655-1658`), and release cannot clear it either, because a phase
     outside `{Verified, RolledBack}` fails the RolledBack evidence branch.

  All four share one cause: a point-in-time compare cannot see an opener that comes after it.

## Proposed change (blueprint `20261208-0754-consolidate-acquire-and-test-hygiene-r3`, `e53c0a77fd98`)

`continue` on an unreadable `fd/` (unknown is not evidence), delete `comm_is_sshd_session` with
`SSHD_SESSION_COMM`, delete the now-callerless `status_is_zombie` and its unit test
(`maintenance_reservation.rs:735-755`); rewrite T1/T2/T3/T4 in
`crates/mem-store/tests/maintenance_reservation_fd_holders.rs` to assert `Ok`, keep T5 (a readable dumpable
holder still refuses — the row that proves the detectable hole did not open) and T7 (zombie), drop
`assert_census_is_exempt_only` (call sites `:423`, `:582`, `:646`) and `unreadable_same_uid_census`, whose
premise no longer exists; add a deterministic gate: `tests/shard_consolidation.rs:182` green while a
`hold-nondumpable` fixture child is alive, driven as a prebuilt binary so a fresh cargo invocation never
contends on the inherited `.tmp/build.lock`. Also `cleanup(&store);` in
`crates/mem-web/tests/api_graph_production.rs:test_graph_reflects_a_pin_after_the_cache_is_warm` (~380 KB temp
root per run, the only one of four tests that omits it) with an assertion that the root is absent afterwards.

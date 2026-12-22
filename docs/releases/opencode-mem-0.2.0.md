# opencode-mem 0.2.0 — 2026-12-23

Local plugin release of the `opencode-mem` OpenCode wrapper and its staged Rust engine. **Not
published.**

## Artifact

- Local tarball: `.tmp/release/opencode-mem-0.2.0.tgz` (gitignored scratch; built locally, **not
  committed and not published**)
- sha256: `9a1ecc31648d1957cf0048aa7663bff161d1b722988cb053ff0a259192a30033`
- size: `29252631` bytes
- files: `17`

Measured with npm 11.19.1. `npm publish` is not available for this build: the `opencode-mem` npm
name belongs to the upstream project, and this host is not logged in to npm.

## Install (local tarball)

```sh
mkdir -p <dir>
tar -xzf opencode-mem-0.2.0.tgz -C <dir>
test -x <dir>/package/engine/linux-x64/opencode-agents-memory
```

Point the OpenCode `"plugin"` entry at the absolute path `<dir>/package`. The tarball omits backup
engine binaries and old web UI bundles; those remain on disk in the source tree for rollback.

## Since 0.1.0

- issue 196 (`5c978b6`): `profile.learning_tick` logs the accepted and dropped item counts.
- issue 180 (`04aaf7f`): policy B — when a named host is configured beside a complete manual block
  and native `dropped.len() > accepted`, profile learning falls back to the external manual arm.
- issue 197 (`bae3ddf`): test-scratch hygiene for dead-PID temp families and read-only shard
  fixtures (test-only).
- Config guidance: `opencode-mem.example.jsonc` and the README now document the two-arm provider
  setup (named host = native arm; complete manual block beside it = external profile-learning
  fallback; host unnamed = manual block is the sole/native arm; named host wins for auto-capture per
  ADR-0028).
- Packaging: `plugin/package.json` version `0.2.0`; `files[]` narrowed to the current engine binary
  and current web UI bundle, excluding `.pre-*`/`.prev` backup binaries, old `web-ui.pre-*` bundles
  and the `.trunk-lock` file.

## Engine and plugin facts

- Engine binary staged from `bae3ddf` (includes `04aaf7f` and `5c978b6`), sha256
  `9dc9e325df5aa495e0b29cf0f1c53df6db473edcd7fc18b163e51d7d1590d44c`.
- `opencode-agents-memory --version` reports `opencode-agents-memory 0.1.0 (bridge 1.0.0)`.
- Platform: `linux-x64` only.
- Web UI bundle: current `web-ui/dist` is byte-identical to the staged engine bundle
  (`diff -rq web-ui/dist plugin/engine/linux-x64/web-ui/dist` exits 0).
- Plugin `dist/**` is byte-identical to `plugin/src/**` (dist-sync tests pass).

## Live config arming

The operator's live `~/.config/opencode/opencode-mem.jsonc` now names the host with
`opencodeProvider: "litellm"` + `opencodeModel: "qwen3.8-flash-next-uncensored-nothink"` and keeps
the manual block beside it as the external profile-learning fallback arm. The change takes effect on
the next OpenCode host restart; no engine restart was performed.

## Known ceilings

- Tarball is unpublished and local-only.
- Engine binary is `linux-x64` only.
- Engine package version string remains `0.1.0`.
- Tarball excludes backup binaries and old web UI bundles, which remain on disk for rollback.
- `.trunk-lock` is excluded from the package only; the staging directory still contains it.

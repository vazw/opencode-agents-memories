# agents-memory 0.2.1 — 2026-12-29

Local plugin release of `@frozatquadtine/agents-memory` (0.2.1), the `opencode-mem` OpenCode wrapper
and its staged Rust engine. The npm package is renamed; the internal plugin id, engine binary,
behavior, and `~/.opencode-mem` paths are unchanged. **Not published to npm by this wave.**

## Rename note

- npm package name: `opencode-mem` -> `@frozatquadtine/agents-memory` (version `0.2.1`).
- Internal plugin id stays `opencode-mem` (`plugin/src/plugin.js` and `plugin/dist/plugin.js`):
  host identity, toast RPC, log component, and `~/.opencode-mem` paths are unaffected.
- Scope decision: the owner's npm login is `frozatquadtine`, which cannot publish under `@vazw`.
- Old `v0.2.0` release/tag is retired (never published to npm); commit `cecb198` remains in git
  history.
- This repository publishes no npm package named `opencode-mem`; plain `opencode-mem` on npm belongs
  to the upstream project.

## Artifact

- GitHub release tag: `v0.2.1`, title `agents-memory 0.2.1`, asset
  `frozatquadtine-agents-memory-0.2.1.tgz`.
- Local tarball: `.tmp/release/frozatquadtine-agents-memory-0.2.1.tgz` (gitignored scratch; built
  locally, **not committed and not published**).
- sha256: `eda8dba65126561160e4abee14cfbb76f9dfa0938b14e793b0d9c5b7dcc00c31`
- size: `29252741` bytes
- files: `17` (dry-run `pack-list OK 17`; npm 11.19.1)

## Install

After the owner publishes to npm:

```sh
npm install @frozatquadtine/agents-memory@0.2.1
```

From the release tarball:

```sh
npm install ./frozatquadtine-agents-memory-0.2.1.tgz
```

## Publish procedure (owner-run, not done by this wave)

Prerequisite: `npm login` as the npm account `frozatquadtine` (owner of the `@frozatquadtine`
scope). Scoped packages default to restricted, so `--access public` is required:

```sh
cd plugin && npm publish --access public
```

Verify with `npm view @frozatquadtine/agents-memory version` -> `0.2.1`.

## Since 0.2.0 (content unchanged)

- issue 196 (`5c978b6`): `profile.learning_tick` logs the accepted and dropped item counts.
- issue 180 (`04aaf7f`): policy B — when a named host is configured beside a complete manual block
  and native `dropped.len() > accepted`, profile learning falls back to the external manual arm.
- issue 197 (`bae3ddf`): test-scratch hygiene for dead-PID temp families and read-only shard
  fixtures (test-only).
- Config guidance: `opencode-mem.example.jsonc` and the README now document the two-arm provider
  setup (named host = native arm; complete manual block beside it = external profile-learning
  fallback; host unnamed = manual block is the sole/native arm; named host wins for auto-capture per
  ADR-0028).
- Packaging: `plugin/package.json` version `0.2.1`; `files[]` narrowed to the current engine binary
  and current web UI bundle, excluding `.pre-*`/`.prev` backup binaries, old `web-ui.pre-*` bundles
  and the `.trunk-lock` file.
- 0.2.0 release notes: issues 196/180/197, config two-arm documentation, live config arming.

## Engine and plugin facts

- Engine binary staged from `bae3ddf` (includes `04aaf7f` and `5c978b6`), sha256
  `9dc9e325df5aa495e0b29cf0f1c53df6db473edcd7fc18b163e51d7d1590d44c`.
- `opencode-agents-memory --version` reports `opencode-agents-memory 0.1.0 (bridge 1.0.0)`.
- Platform: `linux-x64` only.
- Web UI bundle: current `web-ui/dist` is byte-identical to the staged engine bundle
  (`diff -rq web-ui/dist plugin/engine/linux-x64/web-ui/dist` exits 0).
- Plugin `dist/**` is byte-identical to `plugin/src/**` (dist-sync tests pass).

## Live config arming

The operator's live `~/.config/opencode/opencode-mem.jsonc` names the host with
`opencodeProvider: "litellm"` + `opencodeModel: "qwen3.8-flash-next-uncensored-nothink"` and keeps
the manual block beside it as the external profile-learning fallback arm. Unchanged by 0.2.1; takes
effect on the next OpenCode host restart; no engine restart was performed.

## Known ceilings

- npm package is unpublished; publishing is owner-run after `npm login` as `frozatquadtine`.
- Tarball is local-only and gitignored.
- Engine binary is `linux-x64` only.
- Engine package version string remains `0.1.0`.
- Tarball excludes backup binaries and old web UI bundles, which remain on disk for rollback.
- `.trunk-lock` is excluded from the package only; the staging directory still contains it.

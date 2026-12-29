# 199 — rename npm package to @frozatquadtine/agents-memory

Status: done — 2026-12-29 — npm package renamed to `@frozatquadtine/agents-memory` at `0.2.1`, internal plugin id kept `opencode-mem`, v0.2.1 release created; npm unpublished (owner-run publish); v0.2.0 release retired

Filed: 2026-12-30 (owner request; plain `agents-memory` npm name taken; owner npm login `frozatquadtine` cannot publish `@vazw`, so `@frozatquadtine/agents-memory` chosen; future host support).

## What changed

| File / symbol | Change |
| --- | --- |
| `plugin/package.json` | `name`: `opencode-mem` -> `@frozatquadtine/agents-memory`; `version`: `0.2.0` -> `0.2.1`; `files`, `exports`, `repository.directory`, `opencode`, scripts untouched |
| `plugin/src/plugin.js` | entry id hardcoded `const id = "opencode-mem";` (was `pkg.name`); `import pkg from "../package.json" with { type: "json" };` kept |
| `plugin/dist/plugin.js` | identical edit, byte-identical to `src` |
| `plugin/tests/loader-contract.test.mjs` | `test_loader_id_matches_package_name` -> `test_loader_id_is_stable_opencode_mem`, asserts stable literal `opencode-mem` |
| `docs/agents/testing.md` | row for `tests/plugin-loader-contract.test.ts`: renamed test + recorded divergence (upstream asserts id === package name; internal id stays `opencode-mem`, issue 199) |
| `docs/releases/agents-memory-0.2.1.md` | `git mv` from `docs/releases/opencode-mem-0.2.0.md`, rewritten with measured 0.2.1 artifact data |
| `.scratch/rust-port/issues/198-plugin-release-0-2-0-and-config-two-arm.md` | one-line supersede note under Residual ceilings |
| `.tmp/release/frozatquadtine-agents-memory-0.2.1.tgz` | new local gitignored tarball (not committed, not published) |
| `.tmp/release/opencode-mem-0.2.0.tgz` | deleted local gitignored scratch tarball |

Unchanged: `plugin/engine/**`, `web-ui/**`, `example/**`, `README.md`, `opencode-mem.example.jsonc`, live `~/.config/opencode/opencode-mem.jsonc`, `~/.opencode-mem/**`.

## Decisions

- D1 — Package name `@frozatquadtine/agents-memory`: owner npm account `frozatquadtine` cannot publish under `@vazw`; GitHub user stays `vazw`.
- D2 — Version `0.2.1` + new tag/release; misleading `v0.2.0` release/tag retired (never published to npm; commit `cecb198` stays in history). No force-push.
- D3 — Internal plugin id decoupled from package name and stays `opencode-mem` (host identity, toast RPC, logs, `~/.opencode-mem` paths).
- D4 — Release notes moved to `docs/releases/agents-memory-0.2.1.md` and rewritten; README unchanged (its `opencode-mem` mentions are upstream name/local paths).
- D5 — Old scratch tarball removed only after new tarball built and verified; keep gitignored `.tmp/release/frozatquadtine-agents-memory-0.2.1.tgz`.
- D6 — Publishing owner-run, not part of this wave: `npm install @frozatquadtine/agents-memory@0.2.1` (after publish), tarball install `npm install ./frozatquadtine-agents-memory-0.2.1.tgz`, and `cd plugin && npm publish --access public` (scoped packages default restricted). This repo publishes no npm package named `opencode-mem` (that name on npm belongs to upstream).

## Measured evidence

- RED (package renamed, id still `pkg.name`): `cd plugin && node --test tests/*.test.mjs` -> 301 tests, 299 pass, 2 fail:
  `plugin/tests/root-entrypoint.test.mjs::test_root_entrypoint_id_matches_dist` and
  `plugin/tests/v2-loader-contract.test.mjs::test_v2_loader_contract_main_entry_exposes_server_and_setup`
  (actual `@frozatquadtine/agents-memory`, expected `opencode-mem`); `test_loader_id_matches_package_name` still passed.
- GREEN: `cd plugin && node --test tests/*.test.mjs` -> 301 pass / 0 fail (36 test files);
  `cmp plugin/src/plugin.js plugin/dist/plugin.js` rc 0;
  `grep -n 'const id = "opencode-mem"' plugin/src/plugin.js plugin/dist/plugin.js` -> 2 hits (line 1957 each).
- Dry-run assertions (`cd plugin && npm pack --dry-run --json`, npm 11.19.1): `pack-list OK 17 frozatquadtine-agents-memory-0.2.1.tgz`;
  name `@frozatquadtine/agents-memory`, version `0.2.1`; 17 allowed entries, zero backup/old-bundle/`.trunk-lock`/`src/`/`tests/`/`scripts/` entries.
- New tarball `.tmp/release/frozatquadtine-agents-memory-0.2.1.tgz`: sha256
  `eda8dba65126561160e4abee14cfbb76f9dfa0938b14e793b0d9c5b7dcc00c31`, `29252741` bytes, `17` tar entries all prefixed `package/`.
  Extracted smoke check: `package/package.json` name `@frozatquadtine/agents-memory` version `0.2.1`; `package/engine/linux-x64/opencode-agents-memory`
  executable, sha256 `9dc9e325df5aa495e0b29cf0f1c53df6db473edcd7fc18b163e51d7d1590d44c`; `package/dist/plugin.js` contains `const id = "opencode-mem";`.
  Old scratch `.tmp/release/opencode-mem-0.2.0.tgz` deleted with `find -delete`.
- GitHub release `v0.2.1` (title `agents-memory 0.2.1`) with asset `frozatquadtine-agents-memory-0.2.1.tgz`;
  downloaded asset sha256 equals the local tarball above; old `v0.2.0` release/asset/tag retired (`gh release delete v0.2.0 --yes --cleanup-tag`).
- Unchanged baseline: engine binary sha256 `9dc9e325df5aa495e0b29cf0f1c53df6db473edcd7fc18b163e51d7d1590d44c`;
  live `~/.config/opencode/opencode-mem.jsonc` sha256 `71b99d7099b3225cf39fc269297ed51b6eddf1f78c0f333f34f338ad70371e30`;
  `git diff --stat cecb198..HEAD -- plugin/engine web-ui` empty;
  `cargo test -p mem-core --test config_example --test config_census` passes.

## Residual ceilings

- npm package unpublished; owner-run: `npm login` as `frozatquadtine`, then `cd plugin && npm publish --access public`.
- Engine binary `linux-x64` only; engine `--version` remains `0.1.0`.
- Tarball local/gitignored, not committed; backups and old web UI bundles remain on disk for rollback (excluded from package only).

# 198 — prepare opencode-mem 0.2.0 release and document two-arm config

Status: done — 2026-12-23 — plugin 0.2.0 tarball prepared (unpublished), live config arms named host + manual fallback, example/README document two arms; see ## Wave record

Filed: 2026-12-22, out of the owner request to prepare the plugin 0.2.0 release without publishing
and to document/arm the two-arm provider setup.

## What changed

| File / symbol | Change |
| --- | --- |
| `plugin/package.json` | version `0.1.0` -> `0.2.0`; `files[]` replaces `"engine"` with `"engine/*/opencode-agents-memory"`, `"engine/*/web-ui/dist/**"`, `"!engine/*/web-ui/dist/.trunk-lock"` |
| `opencode-mem.example.jsonc` | header wording for not-set-on-purpose keys; commented-only two-arm sketch (host arm + complete manual fallback arm, placeholders only) before the final `}` |
| `README.md` | new `### Auto-capture and profile-learning providers (two arms)` subsection under `## Configuration` |
| `docs/releases/opencode-mem-0.2.0.md` | new committed release notes |
| `~/.config/opencode/opencode-mem.jsonc` | live (owner-authorized): active `opencodeProvider: "litellm"` + `opencodeModel: "qwen3.8-flash-next-uncensored-nothink"`; manual block retained as external profile-learning fallback; stale manual comment updated |
| `.tmp/release/opencode-mem-0.2.0.tgz` | local gitignored tarball (not committed, not published) |
| `plugin/dist/**`, `plugin/engine/**`, `web-ui/dist/**` | unchanged |

## Wave record

Blueprint `20261222-2005-config-two-arm-plugin-release` (sha256 `1db892e78bf4`, SYS-APPROVED
2026-12-23T02:57Z), implemented on HEAD `bae3ddf`.

Measured results:

- Tarball `.tmp/release/opencode-mem-0.2.0.tgz`: sha256
  `9a1ecc31648d1957cf0048aa7663bff161d1b722988cb053ff0a259192a30033`, `29252631` bytes, `17` files
  (dry-run `pack-list OK 17`; extracted smoke set identical, binary executable, `--version` ->
  `opencode-agents-memory 0.1.0 (bridge 1.0.0)`, 4 UI files present, zero backup/old-bundle/
  `.trunk-lock`/`src/`/`tests/`/`scripts/` entries).
- Live config: pre-edit sha `fdb70639ceb18ba5b756c947ff940dd83807946ea9426e2338c3fc28eb5a0f75`
  (15592 bytes); no-clobber backup
  `~/.config/opencode/opencode-mem.jsonc.pre-policy-b-20261222T201201Z` (same sha, `test -f` ok);
  post-edit sha `71b99d7099b3225cf39fc269297ed51b6eddf1f78c0f333f34f338ad70371e30` (16043 bytes).
  6/6 active key greps returned `1`. Plain `--mode=reap-shards` exit 0 with `reap.completed`;
  schema-invalid sentinel fixture exit 70 (`invalid config value at embeddingDimensions`);
  broken-brace control exit 0 with `reap.completed`. Effective on next OpenCode host restart; engine
  not restarted.
- Tests: `cargo test -p mem-core --test config_example` 8/8 pass; `cargo test -p mem-core --test
  config_census` 7/7 pass; `dist-sync*` 4/4 pass; full plugin suite `node --test tests/*.test.mjs`
  301 pass / 0 fail; `node -e` version check passes.
- Release notes cite `5c978b6`, `04aaf7f`, `bae3ddf`, binary full sha `9dc9e325…d44c`, version
  `opencode-agents-memory 0.1.0 (bridge 1.0.0)`; all three commits exist (`git cat-file -t` =
  commit); no private endpoint, key path, or credential in release notes or this record.

Residual ceilings: no npm publish (upstream owns the `opencode-mem` name; not logged in); engine
binary linux-x64 only; engine `--version` remains `0.1.0`; live config effective only on next host
restart; tarball local and uncommitted; backups and old web UI bundles remain on disk for rollback,
excluded from the package only.

2026-12-29: package renamed to @frozatquadtine/agents-memory at 0.2.1; v0.2.0 release retired; see 199.

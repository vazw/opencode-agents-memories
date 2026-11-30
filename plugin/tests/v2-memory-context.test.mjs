// W5.2 `js` shard — the adapter's memory-context cache lifecycle, the half of
// upstream `tests/v2-memory-context.test.ts` this lane owns (blueprint D6.1).
// Five cases: three assert upstream case intents (`:28` retained across model
// steps, `:44` sessions isolated, `:58` empty/failed refresh including `:62`'s
// retry) and two are net-new adapter semantics with no upstream oracle (refresh
// per prompt, compaction drop). The file's *store-backed* subject has no port
// counterpart: its nine upstream cases are partitioned with an owner each in
// `docs/agents/testing.md` — `:35`/`:49`/`:53`/`:65`/`:70` → issue 63, `:83` →
// issue 63 (`inject_on`) plus the unowned transcript predicate, `:70`'s
// injected-only half → issue 52.

import test from "node:test";
import assert from "node:assert/strict";

const ADAPTER_MODULE = "../src/v2/adapter.js";

function createHarness() {
  const hooks = new Map();
  let nextEvent = null;
  let handled = null;
  const ctx = {
    location: {
      directory: "/workspace/project",
      project: { id: "project", directory: "/workspace/project" },
    },
    session: {
      hook: async (name, callback) => {
        hooks.set(name, callback);
      },
      get: async () => ({ location: { directory: "/workspace/project" } }),
    },
    event: {
      async *subscribe({ signal }) {
        while (!signal.aborted) {
          const event = await new Promise((resolve) => {
            nextEvent = resolve;
            signal.addEventListener("abort", () => resolve(null), { once: true });
          });
          if (event) yield event;
          if (handled) handled();
        }
      },
    },
  };

  async function deliver(raw) {
    const deadline = Date.now() + 2000;
    while (typeof nextEvent !== "function") {
      if (Date.now() > deadline) throw new Error("the event subscription never parked");
      await new Promise((resolve) => setTimeout(resolve, 1));
    }
    const seen = new Promise((resolve) => {
      handled = resolve;
    });
    nextEvent(raw);
    await seen;
  }

  return { ctx, hooks, deliver };
}

// A V1-shaped hooks map: each prompt consumes the next injection, and the
// adapter harvests whatever landed on `output.message.parts`.
function createLegacyHooks(injections, prompts = []) {
  return {
    "chat.message": async (input, output) => {
      prompts.push(input);
      const block = injections.shift();
      if (block) output.message.parts.push({ type: "text", text: block, synthetic: true });
    },
    event: async () => {},
  };
}

function contextOf(hooks, sessionID) {
  const event = { sessionID, system: [] };
  return hooks.get("context")(event).then(() => event.system.map((part) => part.text));
}

test("test_v2_memory_context_retains_the_injection_across_model_steps", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const prompts = [];
  const cleanup = await registerV2Adapter(
    harness.ctx,
    createLegacyHooks(["original project knowledge"], prompts)
  );

  await harness.hooks.get("prompt")({
    sessionID: "ses-1",
    messageID: "msg-1",
    prompt: { text: "first turn" },
  });

  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["original project knowledge"]);
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["original project knowledge"],
    "a second model step sees the same retained injection"
  );
  assert.equal(prompts.length, 1, "the V1 hook ran once — the context hook never replays it");

  await cleanup();
});

test("test_v2_memory_context_isolates_sessions", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const cleanup = await registerV2Adapter(
    harness.ctx,
    createLegacyHooks(["session one knowledge", "session two knowledge"])
  );

  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-1", prompt: { text: "one" } });
  await harness.hooks.get("prompt")({ sessionID: "ses-2", messageID: "msg-2", prompt: { text: "two" } });

  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["session one knowledge"]);
  assert.deepEqual(await contextOf(harness.hooks, "ses-2"), ["session two knowledge"]);

  await cleanup();
});

test("test_v2_memory_context_injects_nothing_when_the_v1_hook_injects_nothing", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const legacy = createLegacyHooks(["stale block"]);
  const cleanup = await registerV2Adapter(harness.ctx, legacy);

  // Seed the cache FIRST: with a fresh adapter, "removed the stale block" and
  // "there never was a block" are indistinguishable.
  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-1", prompt: { text: "first" } });
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["stale block"]);

  // Upstream `:58`, empty half: a refresh that SUCCEEDS with nothing drops the
  // block. The V1 hook says so through a non-enumerable `injectStatus` (issue
  // 155) — without that seam an empty answer and a transport failure both
  // return a one-part output, and a failure must KEEP the block.
  legacy["chat.message"] = async (_input, output) => {
    Object.defineProperty(output, "injectStatus", { value: "empty", enumerable: false });
  };
  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-2", prompt: { text: "second" } });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    [],
    "an empty successful answer leaves no stale context behind"
  );

  legacy["chat.message"] = async (_input, output) => {
    output.message.parts.push({ type: "text", text: "after empty lookup", synthetic: true });
  };
  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-3", prompt: { text: "third" } });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["after empty lookup"],
    "a later prompt recovers"
  );

  // Upstream `:58`, failed half — SUPERSEDED by issue 155's owner ruling, which
  // this wave implements. The pin's own words ("the adapter drops the block
  // BEFORE the V1 hook runs") describe exactly the pre-call delete that is
  // gone: a refresh the engine could not answer leaves the previous block in
  // place and asks again next prompt. A failure is not evidence the block was
  // withdrawn.
  legacy["chat.message"] = async () => {
    throw new Error("refresh lookup failed");
  };
  await harness.hooks.get("prompt")({
    sessionID: "ses-1",
    messageID: "msg-4",
    prompt: { text: "fourth" },
  });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["after empty lookup"],
    "a failed refresh keeps the block it could not replace (issue 155)"
  );

  // Upstream `:62` (`result.retried === result.recovered`): the failure must not
  // latch. The next prompt re-asks and caches again, so the session recovers
  // instead of staying memoryless for the rest of its life.
  legacy["chat.message"] = async (_input, output) => {
    output.message.parts.push({ type: "text", text: "recovered after failure", synthetic: true });
  };
  await harness.hooks.get("prompt")({
    sessionID: "ses-1",
    messageID: "msg-5",
    prompt: { text: "fifth" },
  });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["recovered after failure"],
    "a failed refresh does not latch: the next prompt re-asks and recovers"
  );

  await cleanup();
});

test("test_v2_memory_context_refreshes_the_injection_on_each_prompt", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const cleanup = await registerV2Adapter(
    harness.ctx,
    createLegacyHooks(["first prompt block", "second prompt block"])
  );

  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-1", prompt: { text: "first" } });
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["first prompt block"]);

  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-2", prompt: { text: "second" } });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["second prompt block"],
    "each prompt replaces the cached block — V2 system parts live for one request, so they must not accumulate"
  );

  await cleanup();
});

test("test_v2_memory_context_clears_the_injection_after_a_compaction", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const cleanup = await registerV2Adapter(harness.ctx, createLegacyHooks(["before compaction", "after compaction"]));

  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-1", prompt: { text: "first" } });
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["before compaction"]);

  // The `properties` form of the host envelope: the merge must keep the id.
  await harness.deliver({
    type: "session.compaction.ended",
    location: { directory: "/workspace/project" },
    properties: { sessionID: "ses-1" },
  });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["before compaction"],
    "issue 124: compaction preserves same-turn context; historical test name retained"
  );

  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-2", prompt: { text: "second" } });
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["after compaction"]);

  await cleanup();
});

test("test_v2_memory_context_does_not_leak_stale_cache_across_compaction", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  let injected = 0;
  const legacy = {
    "chat.message": async (inp, out) => {
      injected++;
      out.message.parts.push({ type: "text", text: `BLOCK-${injected}`, synthetic: true });
    },
    event: async () => {},
  };
  // first mode: refresh on turn 0, retain cache on later turns until cleanup.
  Object.defineProperty(legacy, "shouldRefresh", {
    enumerable: false,
    value: ({ turnIndex, hasCache }) => !hasCache || turnIndex === 0,
  });

  const cleanup = await registerV2Adapter(harness.ctx, legacy);

  // First prompt (turn 0): inject BLOCK-1
  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "m1", prompt: { text: "first" } });
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["BLOCK-1"]);

  // Compaction event: must NOT delete cache (same-turn preservation per issue 124/AC-8).
  await harness.deliver({ type: "session.compaction.ended", location: { directory: "/workspace/project" }, properties: { sessionID: "ses-1" } });

  // Second prompt (turn 1, first mode with cache): does NOT refresh, retains BLOCK-1.
  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "m2", prompt: { text: "second" } });
  assert.equal(injected, 1, "compaction does not trigger refresh; turn 1 in first mode keeps cache");
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), ["BLOCK-1"], "context persists after compaction same-turn");

  await cleanup();
});

// Issue 179 R7: the restore's sink, in-process. `handleCompacted` hands the
// block to `legacyHooks.acceptRestore`, which writes the SAME per-session cache
// the prompt path fills — so the two lifetimes below are one contract, not two.
test("test_v2_accept_restore_is_replaced_by_the_next_prompt_refresh", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const legacy = createLegacyHooks(["BLOCK-2"]);
  const cleanup = await registerV2Adapter(harness.ctx, legacy);

  assert.equal(typeof legacy.acceptRestore, "function", "the adapter installs the restore sink");
  assert.equal(legacy.acceptRestore("ses-1", "RESTORE-BLOCK"), true, "acceptance is reported to the caller");
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["RESTORE-BLOCK"],
    "the stashed block rides the very next request's system array"
  );

  // The cache is not a second slot: the next prompt's refresh is what the turn
  // boundary serves, and it replaces the stash rather than stacking on it.
  await harness.hooks.get("prompt")({ sessionID: "ses-1", messageID: "msg-1", prompt: { text: "next" } });
  assert.deepEqual(
    await contextOf(harness.hooks, "ses-1"),
    ["BLOCK-2"],
    "the prompt refresh overwrites the restore — one block per request, never two"
  );

  await cleanup();
});

test("test_v2_accept_restore_is_dropped_after_cleanup", { timeout: 5000 }, async () => {
  const { registerV2Adapter } = await import(ADAPTER_MODULE);
  const harness = createHarness();
  const legacy = createLegacyHooks([]);
  const cleanup = await registerV2Adapter(harness.ctx, legacy);

  await cleanup();
  // Cleanup dropped the map; a late restore must not repin memory text in a dead
  // module graph, and it still reports acceptance so no caller falls through to
  // a message write on a torn-down host.
  assert.equal(legacy.acceptRestore("ses-1", "AFTER"), true, "the torn-down sink still owns delivery");
  assert.deepEqual(await contextOf(harness.hooks, "ses-1"), [], "a block stored after cleanup never reaches a request");
});

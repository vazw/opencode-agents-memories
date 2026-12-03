'use strict';
// Memory Explorer Graph CDP cases (blueprint r10, Step 9): A (seven-step
// generation-fence sequence) and C (zero valid project tags).
//
// Harness: serves the built `web-ui/dist` with serve-dist.mjs and answers every
// `/api/*` request through CDP `Fetch` interception. `/api/graph` requests are
// held or served on demand so the stale-response order is exact. Each held
// request is one counted request; counts come from `Fetch.requestPaused`.
//
// Usage: node web-ui/scripts/test-graph-cdp.cjs
//   CDP_PORT (default 9222), GRAPH_CDP_PORT (default 49461), TEST_BASE_URL
//   (optional: an already running static server for the built UI).
const assert = require('node:assert/strict');
const http = require('node:http');
const path = require('node:path');
const { spawn } = require('node:child_process');

const CDP = `http://127.0.0.1:${process.env.CDP_PORT || 9222}`;
const PORT = Number(process.env.GRAPH_CDP_PORT || 49461);
const DIST = path.join(__dirname, '..', 'dist');
const P = 'mem_project_c1c2c3d4e5f67890';
const Q = 'mem_project_d1d2d3d4e5f67890';
const INVALID = 'opencode_project_a1b2';

// The client predicate, re-stated for the harness: the expected initial tag is
// computed from the served project[] with it, never a literal.
const validTag = tag => {
  const segments = tag.split('_');
  if (segments.length < 3) return false;
  return segments[segments.length - 2] === 'project' && /^[0-9a-f]{16}$/.test(segments[segments.length - 1]);
};

const tagEntry = (tag, projectName) => ({ tag, displayName: null, userName: null, userEmail: null, projectPath: null, projectName, gitRepoUrl: null });
const payload = (total, labels) => ({
  facts: { total, leaves: labels.map((label, i) => ({ id: `${label}-${i}`, shardIndex: 0, createdAt: 100 - i, label })) },
  decisions: { total: 0, leaves: [] },
  other: { total: 0, leaves: [] },
});
const P_PAYLOAD = () => payload(1, ['P-leaf-marker']);
const Q_PAYLOAD = () => payload(2, ['Q-leaf-marker', 'Q-leaf-marker-two']);
const ok = data => ({ success: true, data });

const startServer = () => new Promise((resolve, reject) => {
  const child = spawn(process.execPath, [path.join(__dirname, 'serve-dist.mjs'), '--port', String(PORT), '--root', DIST], { stdio: ['ignore', 'pipe', 'pipe'] });
  child.on('error', reject);
  let tries = 0;
  const probe = () => {
    http.get(`http://127.0.0.1:${PORT}/graph`, res => { res.resume(); resolve(child); })
      .on('error', () => { if (++tries > 50) reject(Error('serve-dist did not start')); else setTimeout(probe, 100); });
  };
  probe();
});

async function openPage(url) {
  const target = await (await fetch(`${CDP}/json/new?about:blank`, { method: 'PUT' })).json();
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
  let id = 0;
  const pending = new Map();
  const failures = [];
  const state = { holdNext: false, graphCount: 0, graphLog: [], held: [] };
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    const n = ++id; pending.set(n, [resolve, reject]); ws.send(JSON.stringify({ id: n, method, params }));
  });
  const evaluate = async expression => {
    const r = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw Error(r.exceptionDetails.text);
    return r.result.value;
  };
  const fulfill = (requestId, status, body) => call('Fetch.fulfillRequest', {
    requestId,
    responseCode: status,
    responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
    body: Buffer.from(JSON.stringify(body)).toString('base64'),
  });
  const respond = (requestId, body, status = 200) => fulfill(requestId, status, body).catch(e => failures.push(String(e)));

  ws.onmessage = event => {
    const m = JSON.parse(event.data);
    if (m.method === 'Fetch.requestPaused') {
      handlePaused(m.params);
      return;
    }
    if (!pending.has(m.id)) return;
    const [resolve, reject] = pending.get(m.id);
    pending.delete(m.id);
    m.error ? reject(Error(m.error.message)) : resolve(m.result);
  };

  const handlePaused = ({ requestId, request }) => {
    const url = new URL(request.url);
    if (url.pathname === '/api/graph') {
      const tag = url.searchParams.get('tag');
      state.graphCount += 1;
      state.graphLog.push(tag);
      if (state.holdNext) {
        state.holdNext = false;
        state.held.push({ requestId, tag, seq: state.graphCount });
        return;
      }
      respond(requestId, ok(tag === P ? P_PAYLOAD() : tag === Q ? Q_PAYLOAD() : payload(0, [])));
      return;
    }
    if (url.pathname === '/api/tags') return respond(requestId, ok({ project: state.tags, user: [], memoryTags: [] }));
    if (url.pathname === '/api/projects') return respond(requestId, ok([]));
    if (url.pathname === '/api/user-profile') {
      return respond(requestId, ok({ exists: true, profileData: { preferences: [], patterns: [], workflows: [{ description: 'wf-marker' }] } }));
    }
    respond(requestId, { success: false, error: 'not in fixture' }, 404);
  };

  state.tags = [];
  await call('Page.enable');
  await call('Runtime.enable');
  await call('Fetch.enable', { patterns: [{ urlPattern: '*/api/*' }] });
  const close = async () => {
    ws.close();
    await fetch(`${CDP}/json/close/${target.id}`).catch(() => {});
  };
  return { call, evaluate, state, failures, url, close, page: { navigate: u => call('Page.navigate', { url: u }) } };
}

const waitFor = async (page, expression, label, timeoutMs = 8000) => {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await page.evaluate(`(() => { try { return Boolean(${expression}); } catch (e) { return false; } })()`)) return;
    await new Promise(r => setTimeout(r, 50));
  }
  throw Error(`timed out waiting for: ${label}`);
};
const settle = ms => new Promise(r => setTimeout(r, ms));
const waitGraphCount = async (page, count, label) => {
  const deadline = Date.now() + 8000;
  while (page.state.graphCount < count) {
    if (Date.now() > deadline) throw Error(`${label}: graph count ${page.state.graphCount}, expected ${count}`);
    await settle(50);
  }
};
const selectTag = (page, tag) => page.evaluate(`(() => {
  const s = document.querySelector('[data-testid="graph-tag-select"]');
  s.value = ${JSON.stringify(tag)};
  s.dispatchEvent(new Event('change', { bubbles: true }));
  return true;
})()`);
const textOf = page => page.evaluate('document.body.textContent');

async function caseA(base, tags) {
  const page = await openPage(`${base}/graph`);
  try {
    page.state.tags = tags;
    const expected = tags.map(t => t.tag).find(validTag);
    assert.equal(expected, P, 'first valid served entry must be P');

    // Step 1: load /graph, hold G1 (tag P).
    page.state.holdNext = true;
    await page.call('Page.navigate', { url: `${base}/graph` });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-tag-select"]\')', 'picker');
    await waitFor(page, `document.querySelector('[data-testid="graph-tag-select"]').value === ${JSON.stringify(P)}`, 'initial select value P');
    await waitGraphCount(page, 1, 'step 1');
    for (const id of ['graph-centre', 'graph-workflows', 'graph-projects', 'graph-facts', 'graph-decisions', 'graph-other']) {
      assert.ok(await page.evaluate(`Boolean(document.querySelector('[data-testid="${id}"]'))`), `step 1 hub node ${id}`);
    }
    // Placement: computed grid cells of the six hub nodes. Centre at (2,2); every
    // spoke Chebyshev-adjacent to it; six distinct cells. Raw "auto" => NaN => red.
    const cells = await page.evaluate(`(() => {
      const ids = ['graph-centre', 'graph-workflows', 'graph-projects', 'graph-facts', 'graph-decisions', 'graph-other'];
      const out = {};
      for (const id of ids) {
        const s = getComputedStyle(document.querySelector(\`[data-testid="\${id}"]\`));
        out[id] = [s.gridRowStart, s.gridColumnStart];
      }
      return out;
    })()`);
    const cell = id => cells[id].map(Number);
    assert.deepEqual(cell('graph-centre'), [2, 2], `hub placement: graph-centre gridRowStart/gridColumnStart expected [2,2] got ${JSON.stringify(cells['graph-centre'])}`);
    for (const id of ['graph-workflows', 'graph-projects', 'graph-facts', 'graph-decisions', 'graph-other']) {
      const [r, c] = cell(id);
      const dr = r - 2, dc = c - 2;
      assert.ok(Math.abs(dr) <= 1 && Math.abs(dc) <= 1 && (dr !== 0 || dc !== 0), `hub placement: ${id} not adjacent to centre, got ${JSON.stringify(cells[id])}`);
    }
    assert.equal(new Set(Object.values(cells).map(v => v.map(Number).join(','))).size, 6, `hub placement: six distinct cells, got ${JSON.stringify(cells)}`);
    assert.equal(await page.evaluate('document.querySelectorAll(".graph-spoke li").length'), 1, 'step 1: only the workflow line, no leaves');
    assert.deepEqual(page.state.graphLog, [P], 'step 1 request tag');
    const step1 = await page.evaluate('document.querySelectorAll(".graph-loading").length');
    assert.ok(step1 >= 1, 'step 1: memory spokes loading');

    // Step 2: select Q, G2 served.
    await selectTag(page, Q);
    await waitGraphCount(page, 2, 'step 2');
    await waitFor(page, 'document.body.textContent.includes("Q-leaf-marker")', 'Q leaves after step 2');
    assert.equal((await textOf(page)).includes('P-leaf-marker'), false, 'step 2: no P text');

    // Step 3: release G1 as a P-only 200 payload (stale success).
    const g1 = page.state.held.find(h => h.seq === 1);
    assert.ok(g1, 'G1 must be held');
    await page.call('Fetch.fulfillRequest', {
      requestId: g1.requestId,
      responseCode: 200,
      responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
      body: Buffer.from(JSON.stringify(ok(P_PAYLOAD()))).toString('base64'),
    });
    await settle(400);
    assert.equal((await textOf(page)).includes('P-leaf-marker'), false, 'step 3: stale P success must not render');
    assert.ok((await textOf(page)).includes('Q-leaf-marker'), 'step 3: Q leaves unchanged');
    assert.equal(page.state.graphCount, 2, 'step 3: no new request');

    // Step 4: select P, G3 held.
    page.state.holdNext = true;
    await selectTag(page, P);
    await waitGraphCount(page, 3, 'step 4');
    await waitFor(page, '!document.body.textContent.includes("Q-leaf-marker")', 'leaves cleared at step 4');
    assert.equal((await textOf(page)).includes('P-leaf-marker'), false, 'step 4: no P label while G3 held');

    // Step 5: select Q while G3 held, G4 served.
    await selectTag(page, Q);
    await waitGraphCount(page, 4, 'step 5');
    await waitFor(page, 'document.body.textContent.includes("Q-leaf-marker")', 'Q leaves after step 5');

    // Step 6: release G3 as a 503 error (stale error).
    const g3 = page.state.held.find(h => h.seq === 3);
    assert.ok(g3, 'G3 must be held');
    await page.call('Fetch.fulfillRequest', {
      requestId: g3.requestId,
      responseCode: 503,
      responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
      body: Buffer.from(JSON.stringify({ success: false, error: 'Internal Server Error' })).toString('base64'),
    });
    await settle(400);
    assert.equal(await page.evaluate('Boolean(document.querySelector(\'[data-testid="graph-error"]\'))'), false, 'step 6: stale error must not show error bar');
    assert.ok((await textOf(page)).includes('Q-leaf-marker'), 'step 6: still Q');

    // Step 7: same-tag reselect issues zero requests.
    await selectTag(page, Q);
    await settle(300);
    assert.equal(page.state.graphCount, 4, 'step 7: no new request');

    assert.equal(page.state.graphCount, 4, 'total graph requests');
    assert.deepEqual(page.state.graphLog, [P, Q, P, Q], 'tags in request order');
    assert.deepEqual(page.failures, [], 'no failed fulfilments');
    console.log('PASS A', JSON.stringify({ initial: P, counts: [1, 2, 2, 3, 4, 4, 4], graphLog: page.state.graphLog, discards: 2, applied: 2 }));
  } finally {
    await page.close();
  }
}

async function caseC(base) {
  const page = await openPage(`${base}/graph`);
  try {
    page.state.tags = [tagEntry(INVALID, 'Invalid'), tagEntry('project_c1c2c3d4e5f67890', 'NoHash')];
    await page.call('Page.navigate', { url: `${base}/graph` });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-empty"]\')', 'graph-empty');
    assert.equal(page.state.graphCount, 0, 'no graph request without a valid tag');
    assert.equal(await page.evaluate('Boolean(document.querySelector(\'[data-testid="graph-tag-select"]\'))'), false, 'no select without a valid tag');
    console.log('PASS C', JSON.stringify({ graphRequests: 0 }));
  } finally {
    await page.close();
  }
}

(async () => {
  let server = null;
  const base = process.env.TEST_BASE_URL || `http://127.0.0.1:${PORT}`;
  try {
    if (!process.env.TEST_BASE_URL) server = await startServer();
    const tagsA = [tagEntry(INVALID, 'Invalid'), tagEntry(P, 'Alpha'), tagEntry(Q, 'Bravo')];
    await caseA(base, tagsA);
    await caseC(base);
  } catch (e) {
    console.error('FAIL', e.message);
    process.exitCode = 1;
  } finally {
    if (server) server.kill();
  }
})();

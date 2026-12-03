'use strict';
// Memory Explorer Graph CDP cases (blueprint r18, Step 10): A (zoom, drag,
// tooltip, detail fetch, layer toggle, filter), B (empty payload), C (detail
// 404), D (raster bounds, pan p95, pan-only rebuild counter, rebuild path) and
// E (AC6(d): base-bitmap rebuild ms after a project-filter change at 6,000
// nodes, read from `data-rebuild-ms`).
//
// Harness: serves the built `web-ui/dist` with serve-dist.mjs and answers every
// `/api/*` request through CDP `Fetch` interception. The lane is self-contained:
// it serves its own `/api/graph` payload and its own `/api/memories/<id>` body,
// so it runs whether or not the backend's detail route exists yet.
//
// Pointer coordinates are stage-relative: the blueprint's (200, 200) -> (620,
// 200) is applied to the stage's own rect origin, because the stage starts at
// x = 284 in the 1600 px shell (sider 260 + main padding 24) and an absolute
// (200, 200) would land on the sider, outside the stage that owns the handlers.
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

const N = 60;
const COLS = 10;
// World extent of a real layout: the shipped Barnes-Hut layout puts a 6,151-node
// store at x/y 1268..4237, so a fixture at 100..1000 would sit inside a scale-1
// stage and could not tell a fitted mount from an unfitted one.
const WORLD = { x0: 1200, y0: 1200, step: 60 };
const FULL = ' FULL-CONTENT-TAIL-MARKER';

const content = i => `Memory ${i} ${'x'.repeat(200)}${FULL}`;
const excerpt = i => content(i).slice(0, 96);

const fixtureNodes = () => {
  const nodes = [];
  for (let i = 0; i < N; i += 1) {
    const col = i % COLS;
    const row = Math.floor(i / COLS);
    nodes.push([
      `mem-node-${String(i).padStart(2, '0')}`,
      WORLD.x0 + WORLD.step * col,
      WORLD.y0 + WORLD.step * row,
      i === 0 ? 0 : 1,
      i % 2,
      i === 0 ? 1 : 0,
      2,
      excerpt(i),
    ]);
  }
  return nodes;
};

// 30 kNN pairs and 12 tag pairs: the layer toggle changes `data-edge-count`.
const knnEdges = () => {
  const out = [];
  for (let i = 0; i < 30; i += 1) out.push(i, i + 1);
  return out;
};
const tagEdges = () => {
  const out = [];
  for (let i = 0; i < 12; i += 1) out.push(i, i + COLS);
  return out;
};

const graphPayload = () => ({
  version: '0123456789ab',
  nodes: fixtureNodes(),
  projects: [
    { tag: 'mem_project_c1c2c3d4e5f67890', label: 'Alpha', count: 1 },
    { tag: 'mem_project_d1d2d3d4e5f67890', label: 'Bravo', count: N - 1 },
  ],
  types: ['fact', 'decision'],
  edges: knnEdges(),
  tagEdges: tagEdges(),
});

// AC6(d): the real store is 6,151 nodes, so the filter-rebuild measurement is
// taken on a scaled fixture of the same shape, not the 60-node case-A set.
const BIG = 6000;
const BIG_COLS = 100;
const bigNodes = () => {
  const nodes = [];
  for (let i = 0; i < BIG; i += 1) {
    const col = i % BIG_COLS;
    const row = Math.floor(i / BIG_COLS);
    nodes.push([
      `mem-big-${String(i).padStart(5, '0')}`,
      1200 + col * 30,
      1200 + row * 50,
      i % 2,
      i % 17,
      0,
      2 + (i % 6),
      excerpt(i),
    ]);
  }
  return nodes;
};
const bigEdges = () => {
  const out = [];
  for (let i = 0; i + 1 < BIG; i += 1) out.push(i, i + 1);
  return out;
};
const bigTagEdges = () => {
  const out = [];
  for (let i = 0; i + BIG_COLS < BIG; i += 1) out.push(i, i + BIG_COLS);
  return out;
};
const bigPayload = () => ({
  version: '0123456789ab',
  nodes: bigNodes(),
  projects: [
    { tag: 'mem_project_c1c2c3d4e5f67890', label: 'Alpha', count: BIG / 2 },
    { tag: 'mem_project_d1d2d3d4e5f67890', label: 'Bravo', count: BIG / 2 },
  ],
  types: ['fact', 'decision'],
  edges: bigEdges(),
  tagEdges: bigTagEdges(),
});

const emptyPayload = () => ({
  version: '0123456789ab',
  nodes: [],
  projects: [],
  types: [],
  edges: [],
  tagEdges: [],
});

const detail = id => ({
  id,
  content: content(Number(String(id).replace('mem-node-', '')) || 0),
  containerTag: 'mem_project_c1c2c3d4e5f67890',
  projectName: 'Alpha',
  memoryType: 'fact',
  tags: ['rust', 'graph'],
  isPinned: true,
  createdAt: 1,
  updatedAt: 2,
});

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
  // Fixture switches the cases flip.
  const state = { empty: false, big: false, detailStatus: 200, graphCount: 0, detailHits: [], tags: [] };
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    const n = ++id; pending.set(n, [resolve, reject]); ws.send(JSON.stringify({ id: n, method, params }));
  });
  const evaluate = async expression => {
    const r = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result.value;
  };
  const fulfill = (requestId, status, body) => call('Fetch.fulfillRequest', {
    requestId,
    responseCode: status,
    responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
    body: Buffer.from(JSON.stringify(body)).toString('base64'),
  });
  const respond = (requestId, body, status = 200) => fulfill(requestId, status, body).catch(e => failures.push(String(e)));

  const handlePaused = ({ requestId, request }) => {
    const url = new URL(request.url);
    if (url.pathname === '/api/graph') {
      state.graphCount += 1;
      respond(requestId, ok(state.empty ? emptyPayload() : state.big ? bigPayload() : graphPayload()));
      return;
    }
    if (url.pathname.startsWith('/api/memories/')) {
      const id = decodeURIComponent(url.pathname.slice('/api/memories/'.length));
      state.detailHits.push(id);
      if (state.detailStatus === 404) {
        respond(requestId, { success: false, error: 'Memory not found' }, 404);
      } else {
        respond(requestId, ok(detail(id)));
      }
      return;
    }
    if (url.pathname === '/api/tags') return respond(requestId, ok({ project: state.tags, user: [], memoryTags: [] }));
    respond(requestId, { success: false, error: 'not in fixture' }, 404);
  };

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

  await call('Page.enable');
  await call('Runtime.enable');
  await call('Fetch.enable', { patterns: [{ urlPattern: '*/api/*' }] });
  const close = async () => {
    ws.close();
    await fetch(`${CDP}/json/close/${target.id}`).catch(() => {});
  };
  return { call, evaluate, state, failures, url, close };
}

const settle = ms => new Promise(r => setTimeout(r, ms));

const waitFor = async (page, expression, label, timeoutMs = 8000) => {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await page.evaluate(`(() => { try { return Boolean(${expression}); } catch (e) { return false; } })()`)) return;
    await new Promise(r => setTimeout(r, 50));
  }
  throw Error(`timed out waiting for: ${label}`);
};

const attr = (page, name) => page.evaluate(
  `document.querySelector('[data-testid="graph-status"]').getAttribute(${JSON.stringify(name)})`,
);

const stageRect = page => page.evaluate(`(() => {
  const r = document.querySelector('[data-testid="graph-stage"]').getBoundingClientRect();
  return { left: r.left, top: r.top, width: r.width, height: r.height };
})()`);

const transformOfStage = page => page.evaluate(
  `getComputedStyle(document.querySelector('[data-testid="graph-stage"]')).transform`,
);

const load = async (page, base) => {
  await page.call('Page.navigate', { url: `${base}/graph` });
  await waitFor(page, 'document.querySelector(\'[data-testid="graph-canvas"]\')', 'graph canvas');
  await waitFor(page, 'document.querySelector(\'[data-testid="graph-status"]\')', 'graph status');
};

// Every published number a pass depends on, for the handoff table.
const snapshot = async page => ({
  scale: Number(await attr(page, 'data-scale')),
  tx: Number(await attr(page, 'data-tx')),
  ty: Number(await attr(page, 'data-ty')),
  rebuilds: Number(await attr(page, 'data-rebuilds')),
  stripPx: Number(await attr(page, 'data-strip-px')),
  rasterPx: Number(await attr(page, 'data-raster-px')),
  memMb: await attr(page, 'data-mem-mb'),
  stage: `${await attr(page, 'data-stage-w')}x${await attr(page, 'data-stage-h')}`,
});

const override = (page, width, height, dpr) => page.call('Emulation.setDeviceMetricsOverride', {
  width, height, deviceScaleFactor: dpr, mobile: false,
});

// Pin the stage's own box and wait for the ResizeObserver rebuild.
const pinStage = async (page, width, height) => {
  await page.evaluate(`(() => {
    const stage = document.querySelector('[data-testid="graph-stage"]');
    stage.style.width = ${JSON.stringify(`${width}px`)};
    stage.style.height = ${JSON.stringify(`${height}px`)};
    return true;
  })()`);
  await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-stage-w') === ${JSON.stringify(String(width))} && document.querySelector('[data-testid="graph-status"]').getAttribute('data-stage-h') === ${JSON.stringify(String(height))}`, `pinned stage ${width}x${height}`);
  await settle(120);
};

const mouse = (page, type, x, y, extra = {}) => page.call('Input.dispatchMouseEvent', {
  type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, ...extra,
});

const nodeScreen = async (page, index) => {
  const rect = await stageRect(page);
  const scale = Number(await attr(page, 'data-scale'));
  const tx = Number(await attr(page, 'data-tx'));
  const ty = Number(await attr(page, 'data-ty'));
  const col = index % COLS;
  const row = Math.floor(index / COLS);
  return {
    x: rect.left + (WORLD.x0 + WORLD.step * col) * scale + tx,
    y: rect.top + (WORLD.y0 + WORLD.step * row) * scale + ty,
  };
};

async function caseA(base) {
  const page = await openPage(`${base}/graph`);
  try {
    // The headless default window is 800x600: the stage's centre would fall
    // below the viewport and no wheel or click would hit it. Pin the blueprint
    // window first.
    await override(page, 1600, 1000, 1);
    // Step 1: load /graph; the map is served once.
    await load(page, base);
    assert.equal(await attr(page, 'data-node-count'), String(N), 'step 1 node count');
    assert.equal(page.state.graphCount, 1, 'step 1: exactly one /api/graph request');

    // Step 1b: the mount view is fitted to the stage, and the cloud lands on it.
    const stageBox = await stageRect(page);
    const stageW = Number(await attr(page, 'data-stage-w'));
    const stageH = Number(await attr(page, 'data-stage-h'));
    const fit = Math.min(stageW, stageH) / 4000;
    const mount = Number(await attr(page, 'data-scale'));
    assert.ok(Math.abs(mount - fit) < 1e-3, `step 1b: mount scale ${mount} != fit ${fit}`);
    const firstNode = await nodeScreen(page, 0);
    assert.ok(
      firstNode.x > stageBox.left && firstNode.x < stageBox.left + stageBox.width
        && firstNode.y > stageBox.top && firstNode.y < stageBox.top + stageBox.height,
      `step 1b: node 0 must be inside the stage at mount, got ${JSON.stringify(firstNode)}`,
    );

    // Step 2: wheel in at the stage centre zooms in. A preceding mouse move
    // seeds the pointer: Chromium drops a wheel whose hit test has no position.
    const rect = await stageRect(page);
    const centreX = Math.round(rect.left + rect.width / 2);
    const centreY = Math.round(rect.top + rect.height / 2);
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseMoved', x: centreX, y: centreY, button: 'none', buttons: 0,
    });
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseWheel', x: centreX, y: centreY, deltaX: 0, deltaY: -120,
    });
    await settle(120);
    const zoomed = Number(await attr(page, 'data-scale'));
    // Relative, never an absolute threshold: the mount scale is the 0.224 fit,
    // and one notch is `wheel_factor(-120) = 1.197`, so 0.224 -> 0.268.
    assert.ok(
      zoomed > mount,
      `step 2: one wheel notch must raise data-scale, ${mount} -> ${zoomed}`,
    );

    // Step 3: a sub-threshold drag moves tx/ty, not scale or the rebuild count.
    const before = {
      tx: Number(await attr(page, 'data-tx')),
      ty: Number(await attr(page, 'data-ty')),
      scale: await attr(page, 'data-scale'),
      rebuilds: await attr(page, 'data-rebuilds'),
    };
    const origin = await stageRect(page);
    await mouse(page, 'mousePressed', origin.left + 200, origin.top + 200);
    await mouse(page, 'mouseMoved', origin.left + 230, origin.top + 215, { buttons: 1 });
    await mouse(page, 'mouseMoved', origin.left + 260, origin.top + 230, { buttons: 1 });
    await mouse(page, 'mouseReleased', origin.left + 260, origin.top + 230);
    await settle(120);
    assert.notEqual(Number(await attr(page, 'data-tx')), before.tx, 'step 3: data-tx changed');
    assert.notEqual(Number(await attr(page, 'data-ty')), before.ty, 'step 3: data-ty changed');
    assert.equal(await attr(page, 'data-scale'), before.scale, 'step 3: scale unchanged by a pan');
    assert.equal(await attr(page, 'data-rebuilds'), before.rebuilds, 'step 3: 60 px is under the strip budget');
    assert.equal(await attr(page, 'data-strip-px'), '60', 'step 3: strip is the live travel');

    // Fold the live strip into the transform with one drag past the budget, so
    // the stage wrapper is untranslated and the hover maths below need no live
    // delta. `nodeScreen` then reads data-tx/data-ty straight off the status.
    await mouse(page, 'mousePressed', origin.left + 200, origin.top + 200);
    await mouse(page, 'mouseMoved', origin.left + 660, origin.top + 200, { buttons: 1 });
    await mouse(page, 'mouseReleased', origin.left + 660, origin.top + 200);
    await settle(150);
    assert.equal(await attr(page, 'data-rebuilds'), '1', 'the over-budget drag re-bases once');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'the re-base resets the strip');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 0, 0)', 'the wrapper is untranslated before hover');

    // Step 4: hover node 0 -> the excerpt, never the full-content tail.
    const node0 = await nodeScreen(page, 0);
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: node0.x, y: node0.y, button: 'none', buttons: 0 });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-tooltip"]\')', 'tooltip');
    const tooltip = await page.evaluate('document.querySelector(\'[data-testid="graph-tooltip"]\').textContent');
    assert.ok(tooltip.includes(excerpt(0)), `step 4: tooltip shows the excerpt, got ${JSON.stringify(tooltip)}`);
    assert.ok(!tooltip.includes('FULL-CONTENT-TAIL-MARKER'), 'step 4: the tooltip never carries the full content');

    // Step 5: click node 0 opens the detail panel with the fetched body.
    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node0.x, y: node0.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node0.x, y: node0.y, button: 'left', buttons: 0, clickCount: 1 });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-detail"]\')', 'detail panel');
    const detailText = await page.evaluate('document.querySelector(\'[data-testid="graph-detail"]\').textContent');
    assert.ok(detailText.includes('Alpha'), `step 5: the detail shows the project label, got ${JSON.stringify(detailText)}`);
    assert.ok(detailText.includes('FULL-CONTENT-TAIL-MARKER'), 'step 5: the detail shows the fetched full content');
    assert.deepEqual(page.state.detailHits, ['mem-node-00'], 'step 5: exactly one detail read for node 0');

    // Step 6: the layer toggle changes edges, never visibility.
    const edgeCount = await attr(page, 'data-edge-count');
    const visibleCount = await attr(page, 'data-visible-count');
    await page.evaluate('document.querySelector(\'[data-testid="graph-layer-toggle"]\').click()');
    await settle(120);
    assert.notEqual(await attr(page, 'data-edge-count'), edgeCount, 'step 6: the layer changes the edge count');
    assert.equal(await attr(page, 'data-visible-count'), visibleCount, 'step 6: the layer never changes visibility');

    // Step 7: the project filter narrows visibility and moves nothing.
    const beforeFilter = {
      tx: await attr(page, 'data-tx'),
      ty: await attr(page, 'data-ty'),
      scale: await attr(page, 'data-scale'),
      visible: await attr(page, 'data-visible-count'),
    };
    await page.evaluate(`(() => {
      const select = document.querySelector('[data-testid="graph-project-filter"]');
      select.value = '0';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    })()`);
    await settle(120);
    const afterFilter = await attr(page, 'data-visible-count');
    assert.ok(Number(afterFilter) < Number(beforeFilter.visible), `step 7: filtering narrows visibility (${beforeFilter.visible} -> ${afterFilter})`);
    assert.equal(await attr(page, 'data-tx'), beforeFilter.tx, 'step 7: tx is byte-identical');
    assert.equal(await attr(page, 'data-ty'), beforeFilter.ty, 'step 7: ty is byte-identical');
    assert.equal(await attr(page, 'data-scale'), beforeFilter.scale, 'step 7: scale is byte-identical');

    assert.deepEqual(page.failures, [], 'no failed fulfilments');
    console.log('PASS A', JSON.stringify({
      nodes: N,
      detailHits: page.state.detailHits,
      graphRequests: page.state.graphCount,
      mountScale: mount,
      scale: zoomed,
      filteredVisible: afterFilter,
    }));
  } finally {
    await page.close();
  }
}

async function caseB(base) {
  const page = await openPage(`${base}/graph`);
  try {
    // The headless default window is 800x600: the stage's centre would fall
    // below the viewport and no wheel or click would hit it. Pin the blueprint
    // window first.
    await override(page, 1600, 1000, 1);
    page.state.empty = true;
    await load(page, base);
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-empty"]\')', 'graph-empty');
    assert.equal(await attr(page, 'data-node-count'), '0', 'case B: zero nodes');
    console.log('PASS B', JSON.stringify({ nodeCount: 0 }));
  } finally {
    await page.close();
  }
}

async function caseC(base) {
  const page = await openPage(`${base}/graph`);
  try {
    // The headless default window is 800x600: the stage's centre would fall
    // below the viewport and no wheel or click would hit it. Pin the blueprint
    // window first.
    await override(page, 1600, 1000, 1);
    page.state.detailStatus = 404;
    await load(page, base);
    assert.equal(await attr(page, 'data-node-count'), String(N), 'case C: the graph is loaded');
    const node0 = await nodeScreen(page, 0);
    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node0.x, y: node0.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node0.x, y: node0.y, button: 'left', buttons: 0, clickCount: 1 });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-detail-removed"]\')', 'graph-detail-removed');
    assert.equal(await attr(page, 'data-node-count'), String(N), 'case C: the graph is untouched by a 404');
    console.log('PASS C', JSON.stringify({ nodeCount: N, removed: true }));
  } finally {
    await page.close();
  }
}

async function caseD(base) {
  const page = await openPage(`${base}/graph`);
  try {
    // Pass 1: 1600 x 1000 at dpr 1, stage pinned to 1292 x 896.
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-stage-h') === '896'`, 'natural stage height 896');
    const naturalWidth = Number(await attr(page, 'data-stage-w'));
    assert.ok(naturalWidth >= 1277 && naturalWidth <= 1292, `pass 1: natural stage width ${naturalWidth} outside 1277..=1292`);
    await pinStage(page, 1292, 896);
    assert.equal(await attr(page, 'data-mem-mb'), '19.3', 'pass 1: mem_mb at 1292x896 dpr 1');

    // 120 rAF frames of a 2 px drag: 240 px, under the 323 px budget.
    const frames = await page.evaluate(`new Promise(resolve => {
      const stage = document.querySelector('[data-testid="graph-stage"]');
      const r = stage.getBoundingClientRect();
      const x0 = r.left + 200;
      const y0 = r.top + 200;
      const fire = (type, x, y, buttons) => stage.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, clientX: x, clientY: y, pointerId: 1, buttons,
      }));
      fire('pointerdown', x0, y0, 1);
      const frames = [];
      let last = performance.now();
      let i = 0;
      const step = () => {
        const now = performance.now();
        frames.push(now - last);
        last = now;
        i += 1;
        fire('pointermove', x0 + 2 * i, y0, 1);
        if (i < 120) requestAnimationFrame(step);
        else { fire('pointerup', x0 + 240, y0, 0); resolve(frames); }
      };
      requestAnimationFrame(step);
    })`);
    const sorted = frames.slice().sort((a, b) => a - b);
    const p95 = sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * 0.95))];
    await settle(120);
    assert.ok(p95 <= 20, `pass 1: pan p95 ${p95.toFixed(2)} ms exceeds 20 ms`);
    assert.equal(await attr(page, 'data-rebuilds'), '0', 'pass 1: 240 px of travel never re-bases');
    assert.equal(await attr(page, 'data-strip-px'), '240', 'pass 1: the live strip is 240 px');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 240, 0)', 'pass 1: the wrapper transform carries the strip');
    assert.equal(await attr(page, 'data-mem-mb'), '19.3', 'pass 1: mem_mb unchanged by pan');

    // A filter change redraws the base but is not a pan re-base.
    await page.evaluate(`(() => {
      const select = document.querySelector('[data-testid="graph-project-filter"]');
      select.value = '1';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    })()`);
    await settle(250);
    assert.equal(await attr(page, 'data-rebuilds'), '0', 'pass 1: a filter change never bumps data-rebuilds');
    const pass1 = await snapshot(page);

    // Pass 2: same window, dpr 2.
    await override(page, 1600, 1000, 2);
    await load(page, base);
    await pinStage(page, 1292, 896);
    assert.equal(await attr(page, 'data-mem-mb'), '47.0', 'pass 2: mem_mb at dpr 2');
    const pass2 = await snapshot(page);

    // Pass 3: 6000 x 3000 at dpr 1 — the sqrt cap.
    await override(page, 6000, 3000, 1);
    await load(page, base);
    await pinStage(page, 5692, 2896);
    assert.equal(await attr(page, 'data-raster-px'), '15497352', 'pass 3: the capped raster box');
    assert.ok(Number(await attr(page, 'data-raster-px')) <= 15500000, 'pass 3: raster box within the cap');
    assert.equal(await attr(page, 'data-mem-mb'), '104.0', 'pass 3: mem_mb at the cap');
    const pass3 = await snapshot(page);

    // Pass 4: 2560 x 1600 at dpr 2.
    await override(page, 2560, 1600, 2);
    await load(page, base);
    await pinStage(page, 2252, 1496);
    assert.equal(await attr(page, 'data-mem-mb'), '95.9', 'pass 4: mem_mb at 2252x1496 dpr 2');
    const pass4 = await snapshot(page);

    // Pass 5: the rebuild path. Back to 1600 x 1000 dpr 1, reload, pin, then one
    // 420 px pointermove — past the 323 px budget.
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await pinStage(page, 1292, 896);
    assert.equal(await attr(page, 'data-rebuilds'), '0', 'pass 5: fresh reload starts at 0 rebuilds');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'pass 5: fresh reload starts with no strip');
    assert.equal(await attr(page, 'data-tx'), '0', 'pass 5: fresh reload starts at tx 0');
    const origin = await stageRect(page);
    await page.call('Input.dispatchMouseEvent', {
      type: 'mousePressed', x: origin.left + 200, y: origin.top + 200, button: 'left', buttons: 1, clickCount: 1,
    });
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseMoved', x: origin.left + 620, y: origin.top + 200, button: 'left', buttons: 1,
    });
    await settle(150);
    assert.equal(await attr(page, 'data-rebuilds'), '1', 'pass 5: 420 px re-bases once');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'pass 5: the re-base resets the strip');
    assert.equal(await attr(page, 'data-tx'), '420', 'pass 5: the committed offset is carried');
    assert.equal(await attr(page, 'data-ty'), '0', 'pass 5: no vertical travel');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 0, 0)', 'pass 5: the wrapper transform is reset');
    const pass5 = await snapshot(page);

    // Pass 5b: one more pixel with the button still held. The drag origin must
    // have re-based at the commit, so this move is 1 px, not the 421 px since
    // pointerdown. Without the re-base: tx 841, data-rebuilds 2, strip 0.
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseMoved', x: origin.left + 621, y: origin.top + 200, button: 'left', buttons: 1,
    });
    await settle(120);
    assert.equal(await attr(page, 'data-tx'), '421', 'pass 5b: a post-commit move adds 1 px');
    assert.equal(await attr(page, 'data-rebuilds'), '1', 'pass 5b: no second re-base');
    assert.equal(await attr(page, 'data-strip-px'), '1', 'pass 5b: the strip restarts from the commit');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 1, 0)', 'pass 5b: 1 px carried');
    const pass5b = await snapshot(page);
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseReleased', x: origin.left + 621, y: origin.top + 200, button: 'left', buttons: 0, clickCount: 1,
    });
    await settle(120);

    assert.deepEqual(page.failures, [], 'no failed fulfilments');
    console.log('PASS D', JSON.stringify({
      pass1: { ...pass1, dpr: 1, p95: Number(p95.toFixed(2)), transform: 'matrix(1, 0, 0, 1, 240, 0)' },
      pass2: { ...pass2, dpr: 2 },
      pass3: { ...pass3, dpr: 1 },
      pass4: { ...pass4, dpr: 2 },
      pass5: { ...pass5, transform: 'matrix(1, 0, 0, 1, 0, 0)' },
      pass5b: { ...pass5b, transform: 'matrix(1, 0, 0, 1, 1, 0)' },
    }));
  } finally {
    await page.close();
  }
}

async function caseE(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    page.state.big = true;
    await load(page, base);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-node-count') === '${BIG}'`, `big node count ${BIG}`);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-stage-h') === '896'`, 'big natural stage height 896');
    await pinStage(page, 1292, 896);
    assert.equal(await attr(page, 'data-node-count'), String(BIG), 'case E: 6000 nodes');

    const measure = async value => {
      await page.evaluate(`(() => {
        const select = document.querySelector('[data-testid="graph-project-filter"]');
        select.value = ${JSON.stringify(value)};
        select.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
      })()`);
      await settle(200);
      return {
        ms: Number(await attr(page, 'data-rebuild-ms')),
        visible: Number(await attr(page, 'data-visible-count')),
      };
    };

    // Three switches: alternate the project filter, so each one redraws the base.
    // The visible count proves the redraw actually happened (not a stale read).
    const readings = [await measure('0'), await measure(''), await measure('1')];
    assert.deepEqual(
      readings.map(r => r.visible),
      [BIG / 2, BIG, BIG / 2],
      'case E: each switch redraws the base for a different project set',
    );
    const samples = readings.map(r => r.ms);
    const sorted = samples.slice().sort((a, b) => a - b);
    const p50 = sorted[Math.floor(sorted.length / 2)];
    const max = sorted[sorted.length - 1];
    assert.equal(await attr(page, 'data-node-count'), String(BIG), 'case E: 6000 nodes after the switches');
    assert.deepEqual(page.failures, [], 'case E: no failed fulfilments');
    console.log('PASS E', JSON.stringify({ nodes: BIG, switches: samples.length, samples, p50, max }));
  } finally {
    await page.close();
  }
}

(async () => {
  let server = null;
  const base = process.env.TEST_BASE_URL || `http://127.0.0.1:${PORT}`;
  try {
    if (!process.env.TEST_BASE_URL) server = await startServer();
    await caseA(base);
    await caseB(base);
    await caseC(base);
    await caseD(base);
    await caseE(base);
  } catch (e) {
    console.error('FAIL', e.message);
    process.exitCode = 1;
  } finally {
    if (server) server.kill();
  }
})();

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
      if (state.detailStatus !== 200) {
        respond(requestId, { success: false, error: 'Memory unavailable' }, state.detailStatus);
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

// The drawer's close is a CSS transition: `display: none` lands only on
// leave-finish (`transitionend` or a `timeout + 1` fallback), never on the next
// tick. Absence is legal too — before the first open Teleport has not mounted.
const waitClosed = (page, label = 'drawer closed') => waitFor(
  page,
  `(() => { const d = document.querySelector('.thaw-overlay-drawer'); return !d || getComputedStyle(d).display === 'none'; })()`,
  label,
);

const pressEsc = page => page.evaluate(
  `window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true })); true`,
);

const activeTestId = page => page.evaluate(
  `(() => { const a = document.activeElement; return a ? a.getAttribute('data-testid') : null; })()`,
);

const attr = (page, name) => page.evaluate(
  `document.querySelector('[data-testid="graph-status"]').getAttribute(${JSON.stringify(name)})`,
);

// A missing hook must be RED, not `0`: `attr` yields null for an absent
// attribute, which `Number(null)` would silently turn into 0.
const attrRequired = async (page, name) => {
  const value = await attr(page, name);
  if (value === null) throw Error(`missing attribute ${name} on graph-status`);
  return value;
};

const stageRect = page => page.evaluate(`(() => {
  const r = document.querySelector('[data-testid="graph-stage"]').getBoundingClientRect();
  return { left: r.left, top: r.top, width: r.width, height: r.height };
})()`);

// The pan translate lives on the `.graph-move` wrapper, never on the clipped
// stage (an element's clip is applied before its own transform).
const transformOfStage = page => page.evaluate(
  `getComputedStyle(document.querySelector('[data-testid="graph-move"]')).transform`,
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

// The drawer must not resize or rebuild the stage. The discriminators are the
// live rect (a dropped scrollbar widens 1277 -> 1292), `data-stage-w` once it
// settles, and `data-draws`/`data-raster-px` (a redraw bumps both).
const stageSnapshot = async page => {
  const rect = await stageRect(page);
  return {
    rectW: rect.width,
    rectH: rect.height,
    stageW: await attr(page, 'data-stage-w'),
    stageH: await attr(page, 'data-stage-h'),
    draws: await attr(page, 'data-draws'),
    rasterPx: await attr(page, 'data-raster-px'),
    scale: await attr(page, 'data-scale'),
    tx: await attr(page, 'data-tx'),
    ty: await attr(page, 'data-ty'),
  };
};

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
    await mouse(page, 'mousePressed', origin.left + 200, origin.top + 200, { modifiers: 8 });
    await mouse(page, 'mouseMoved', origin.left + 230, origin.top + 215, { buttons: 1 });
    await mouse(page, 'mouseMoved', origin.left + 260, origin.top + 230, { buttons: 1 });
    await mouse(page, 'mouseReleased', origin.left + 260, origin.top + 230);
    await settle(120);
    // The release settles: the residual folds into the transform, the wrapper
    // returns to identity, and the strip resets — one re-base for the settle.
    assert.equal(await attr(page, 'data-tx'), String(before.tx + 60), 'step 3: the settle folds 60 px into tx');
    assert.equal(await attr(page, 'data-ty'), String(before.ty + 30), 'step 3: the settle folds 30 px into ty');
    assert.equal(await attr(page, 'data-scale'), before.scale, 'step 3: scale unchanged by a pan');
    assert.equal(await attr(page, 'data-rebuilds'), String(Number(before.rebuilds) + 1), 'step 3: the settle re-bases once');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'step 3: the settle resets the strip to 0');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 0, 0)', 'step 3: the wrapper is untranslated after the settle');

    // Fold the live strip into the transform with one drag past the budget, so
    // the wrapper is untranslated and the hover maths below need no live delta.
    // `nodeScreen` then reads data-tx/data-ty straight off the status.
    await mouse(page, 'mousePressed', origin.left + 200, origin.top + 200, { modifiers: 8 });
    await mouse(page, 'mouseMoved', origin.left + 660, origin.top + 200, { buttons: 1 });
    await mouse(page, 'mouseReleased', origin.left + 660, origin.top + 200);
    await settle(150);
    assert.equal(await attr(page, 'data-rebuilds'), String(Number(before.rebuilds) + 2), 'the over-budget drag re-bases once, on top of the settle');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'the re-base resets the strip');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 0, 0)', 'the wrapper is untranslated before hover');

    // Step 4: hover node 0 -> the excerpt, never the full-content tail.
    const node0 = await nodeScreen(page, 0);
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: node0.x, y: node0.y, button: 'none', buttons: 0 });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-tooltip"]\')', 'tooltip');
    const tooltip = await page.evaluate('document.querySelector(\'[data-testid="graph-tooltip"]\').textContent');
    assert.ok(tooltip.includes(excerpt(0)), `step 4: tooltip shows the excerpt, got ${JSON.stringify(tooltip)}`);
    assert.ok(!tooltip.includes('FULL-CONTENT-TAIL-MARKER'), 'step 4: the tooltip never carries the full content');

    // Step 5: click node 0 opens the bottom drawer with the fetched body. The
    // drawer contract: closed and absent before the first open, 320 px and
    // non-modal after, no stage resize, live stage above it, one click on a
    // second node updates in place, the header button and Esc both close, and a
    // close restores focus without scrolling.
    const beforeDrawer = await stageSnapshot(page);
    // R1: the universal hook exists and reads false before any node is clicked.
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'step 5: the drawer is closed before the click');
    // R2: Teleport has not mounted the shell yet.
    assert.equal(
      await page.evaluate(`document.querySelector('[data-testid="graph-drawer"]')`),
      null,
      'step 5: the drawer node does not exist before the first open',
    );

    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node0.x, y: node0.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node0.x, y: node0.y, button: 'left', buttons: 0, clickCount: 1 });
    await waitFor(page, `document.querySelector('[data-testid="graph-drawer"]')`, 'graph-drawer');
    await waitFor(page, `document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail"]')`, 'graph-detail inside drawer');

    // R3: bottom, 320 px, non-modal, Teleported outside the panel.
    const shell = await page.evaluate(`(() => {
      const d = document.querySelector('[data-testid="graph-drawer"]');
      const s = d && d.closest('.thaw-overlay-drawer');
      if (!s) return null;
      const r = s.getBoundingClientRect();
      return {
        role: s.getAttribute('role'),
        ariaModal: s.getAttribute('aria-modal'),
        className: s.className,
        offsetHeight: s.offsetHeight,
        bottomGap: window.innerHeight - r.bottom,
        inPanel: document.querySelector('[data-testid="graph-panel"]').contains(s),
        heading: (document.querySelector('.thaw-drawer-header-title__heading') || {}).textContent || null,
        backdrop: document.querySelector('.thaw-overlay-drawer__backdrop'),
      };
    })()`);
    assert.ok(shell, 'step 5: the drawer shell is missing');
    assert.equal(shell.role, 'dialog', 'R3: the shell is a dialog');
    assert.equal(shell.ariaModal, 'false', 'R3: a NonModal drawer sets aria-modal=false');
    assert.ok(shell.className.includes('thaw-overlay-drawer--position-bottom'), `R3: not bottom-anchored, got ${shell.className}`);
    assert.equal(shell.offsetHeight, 320, 'R3: DrawerSize::Small is 320 px');
    assert.ok(shell.bottomGap <= 1, `R3: the drawer is not flush with the viewport bottom, gap ${shell.bottomGap}`);
    assert.equal(shell.inPanel, false, 'R3: the Teleported drawer must sit outside .graph-panel');
    assert.equal(shell.heading, 'Memory details', 'R3: the header heading is missing');
    assert.equal(shell.backdrop, null, 'R3: a NonModal drawer has no backdrop');

    // R4: the fetched body lives inside the drawer, and only one read happened.
    const drawerText = await page.evaluate(`document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail"]').textContent`);
    assert.ok(drawerText.includes('Alpha'), `R4: the drawer shows the project label, got ${JSON.stringify(drawerText)}`);
    assert.ok(drawerText.includes('FULL-CONTENT-TAIL-MARKER'), 'R4: the drawer shows the fetched full content');
    assert.deepEqual(page.state.detailHits, ['mem-node-00'], 'R4: exactly one detail read for node 0');

    // R5: focus enters the drawer; the action slot landed; Tab wraps both ways.
    await waitFor(page, `document.activeElement && document.activeElement.getAttribute('data-testid') === 'graph-drawer'`, 'focus enters the drawer');
    assert.equal(await activeTestId(page), 'graph-drawer', 'R5: focus lands on the drawer shell');
    assert.equal(
      await page.evaluate(`(() => { const b = document.querySelector('[data-testid="graph-drawer-close"]'); return b && b.parentElement ? b.parentElement.className : null; })()`),
      'thaw-drawer-header-title__action',
      'R5: the close button is in the DrawerHeaderTitleAction slot',
    );
    const tabFrom = shift => page.evaluate(`(() => {
      const el = document.activeElement || document.body;
      el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', code: 'Tab', bubbles: true, cancelable: true, shiftKey: ${shift} }));
      return document.activeElement ? document.activeElement.getAttribute('data-testid') : null;
    })()`);
    assert.equal(await tabFrom(false), 'graph-drawer-close', 'R5: Tab from the shell reaches the close button');
    assert.equal(await tabFrom(true), null, 'R5: Shift+Tab from the close button reaches the explorer link');
    assert.equal(
      await page.evaluate(`(() => { const a = document.activeElement; return a ? (a.tagName === 'A' && a.textContent) : null; })()`),
      'Open in Explorer',
      'R5: Shift+Tab lands on the explorer link',
    );
    assert.equal(await tabFrom(false), 'graph-drawer-close', 'R5: Tab from the explorer link wraps to the close button');

    // R6: the open did not resize or rebuild the stage. Poll the settled width:
    // the attribute trails the rect after a lock injection.
    await settle(400);
    await waitFor(
      page,
      `document.querySelector('[data-testid="graph-status"]').getAttribute('data-stage-w') === ${JSON.stringify(beforeDrawer.stageW)}`,
      'stage width unchanged while the drawer is open',
    );
    assert.deepEqual(await stageSnapshot(page), beforeDrawer, 'R6: opening the drawer resizes or rebuilds the stage');

    // R7: non-modal — the stage above the drawer is live.
    const probe = await page.evaluate(`(() => {
      const rect = document.querySelector('[data-testid="graph-stage"]').getBoundingClientRect();
      const el = document.elementFromPoint(rect.left + 20, rect.top + 20);
      return el ? {
        inStage: Boolean(el.closest('[data-testid="graph-stage"]')),
        inDrawer: Boolean(document.querySelector('[data-testid="graph-drawer"]').contains(el)),
      } : null;
    })()`);
    assert.ok(probe && probe.inStage, `R7: the stage above the drawer is not hit-testable, got ${JSON.stringify(probe)}`);
    assert.equal(probe.inDrawer, false, 'R7: the probe point must not land in the drawer');

    // R8: one click on a second node updates the open drawer in place.
    await page.evaluate(`window.__drawer = document.querySelector('[data-testid="graph-drawer"]'); true`);
    const node1 = await nodeScreen(page, 1);
    await mouse(page, 'mousePressed', node1.x, node1.y);
    await mouse(page, 'mouseReleased', node1.x, node1.y);
    await waitFor(
      page,
      `(() => { const d = document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail"]'); return d && d.textContent.includes('Memory 1 '); })()`,
      'drawer shows Memory 1',
    );
    const r8 = await page.evaluate(`(() => {
      const d = document.querySelector('[data-testid="graph-drawer"]');
      return {
        same: d === window.__drawer,
        open: document.querySelector('[data-testid="graph-status"]').getAttribute('data-drawer-open'),
        text: d.querySelector('[data-testid="graph-detail"]').textContent,
      };
    })()`);
    assert.equal(r8.same, true, 'R8: the drawer element is not remounted on the second node');
    assert.equal(r8.open, 'true', 'R8: the drawer stays open');
    assert.ok(r8.text.includes('Memory 1'), 'R8: the drawer shows node 1');
    assert.ok(!r8.text.includes('Memory 0 '), 'R8: the drawer no longer shows node 0');
    assert.deepEqual(page.state.detailHits, ['mem-node-00', 'mem-node-01'], 'R8: exactly one read per click');

    // R9: the header button closes cleanly and hands focus back.
    await page.evaluate(`document.querySelector('[data-testid="graph-drawer-close"]').click(); true`);
    await waitClosed(page, 'R9 drawer closed');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'R9: the header button closes the drawer');
    assert.equal(
      await page.evaluate(`getComputedStyle(document.querySelector('.thaw-overlay-drawer')).display`),
      'none',
      'R9: the closed drawer is display:none',
    );
    assert.equal(
      await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`),
      null,
      'R9: the detail container is gone after the close',
    );
    assert.equal(page.state.detailHits.length, 2, 'R9: closing issues no detail read');
    await waitFor(page, `document.activeElement && document.activeElement.getAttribute('data-testid') === 'graph-stage'`, 'focus returns to the stage');
    await waitFor(
      page,
      `document.querySelector('[data-testid="graph-status"]').getAttribute('data-stage-w') === ${JSON.stringify(beforeDrawer.stageW)}`,
      'stage width unchanged after the close',
    );
    await settle(150);
    assert.deepEqual(await stageSnapshot(page), beforeDrawer, 'R9/R6: closing resizes or rebuilds nothing');

    // R10: Esc closes from the stage, and reopening re-fetches the same node.
    const node0b = await nodeScreen(page, 0);
    await mouse(page, 'mousePressed', node0b.x, node0b.y);
    await mouse(page, 'mouseReleased', node0b.x, node0b.y);
    await waitFor(
      page,
      `(() => {
        const s = document.querySelector('[data-testid="graph-status"]');
        const d = document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail"]');
        return s.getAttribute('data-drawer-open') === 'true' && Boolean(d) && d.textContent.includes('Memory 0 ');
      })()`,
      'drawer reopens on node 0',
    );
    assert.deepEqual(page.state.detailHits, ['mem-node-00', 'mem-node-01', 'mem-node-00'], 'R10: reopening re-fetches the same node');
    await settle(120);
    await page.evaluate(`document.querySelector('[data-testid="graph-stage"]').focus(); true`);
    await pressEsc(page);
    await waitClosed(page, 'R10 drawer closed by Escape');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'R10: Escape closes the drawer');
    await waitFor(page, `document.activeElement && document.activeElement.getAttribute('data-testid') === 'graph-stage'`, 'focus returns to the stage after Escape');
    assert.deepEqual(await stageSnapshot(page), beforeDrawer, 'R10: the Escape close resizes or rebuilds nothing');

    // R14: closing restores focus without scrolling the page.
    await page.evaluate(`window.scrollTo(0, 150); true`);
    await settle(60);
    const node0c = await nodeScreen(page, 0);
    await mouse(page, 'mousePressed', node0c.x, node0c.y);
    await mouse(page, 'mouseReleased', node0c.x, node0c.y);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-drawer-open') === 'true'`, 'drawer opens after the scroll');
    assert.equal(await page.evaluate('window.scrollY'), 150, 'R14: opening does not scroll the page');
    await page.evaluate(`document.querySelector('[data-testid="graph-drawer-close"]').click(); true`);
    await waitClosed(page, 'R14 drawer closed');
    const scrollY = await page.evaluate('window.scrollY');
    assert.ok(Math.abs(scrollY - 150) <= 1, `R14: closing restores the page scroll, got ${scrollY}`);
    assert.equal(await activeTestId(page), 'graph-stage', 'R14: focus returns to the stage after the guarded close');
    await page.evaluate(`window.scrollTo(0, 0); true`);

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
      drawerOpen: true,
      drawerHeight: shell.offsetHeight,
      hits: page.state.detailHits.length,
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
    const beforeDrawer = await stageSnapshot(page);

    // R11: the 404 surfaces inside the drawer and the graph is untouched.
    const node0 = await nodeScreen(page, 0);
    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node0.x, y: node0.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node0.x, y: node0.y, button: 'left', buttons: 0, clickCount: 1 });
    await waitFor(page, `document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail-removed"]')`, 'removed inside the drawer');
    const r11 = await page.evaluate(`(() => {
      const el = document.querySelector('[data-testid="graph-detail-removed"]');
      const drawer = document.querySelector('[data-testid="graph-drawer"]');
      return {
        text: el ? el.textContent : null,
        contained: Boolean(el && drawer && drawer.contains(el)),
        open: document.querySelector('[data-testid="graph-status"]').getAttribute('data-drawer-open'),
      };
    })()`);
    assert.equal(r11.text, 'This memory no longer exists.', 'R11: the 404 message is exact');
    assert.equal(r11.contained, true, 'R11: the removed message is inside the drawer');
    assert.equal(r11.open, 'true', 'R11: the drawer opens for the 404');
    assert.equal(await attr(page, 'data-node-count'), String(N), 'R11: the graph is untouched by a 404');
    assert.deepEqual(await stageSnapshot(page), beforeDrawer, 'R11: the 404 read resizes or rebuilds nothing');

    // Close by Escape and wait for the transition to finish before the next click.
    await pressEsc(page);
    await waitClosed(page, 'C drawer closed by Escape');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'R11: Escape closes the 404 drawer');

    // R12: a 500 surfaces as the error state, drawer-scoped.
    page.state.detailStatus = 500;
    const node0b = await nodeScreen(page, 0);
    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node0b.x, y: node0b.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node0b.x, y: node0b.y, button: 'left', buttons: 0, clickCount: 1 });
    await waitFor(page, `document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail-error"]')`, 'error inside the drawer');
    const r12 = await page.evaluate(`(() => {
      const el = document.querySelector('[data-testid="graph-detail-error"]');
      const drawer = document.querySelector('[data-testid="graph-drawer"]');
      return {
        text: el ? el.textContent : null,
        contained: Boolean(el && drawer && drawer.contains(el)),
        open: document.querySelector('[data-testid="graph-status"]').getAttribute('data-drawer-open'),
      };
    })()`);
    assert.equal(r12.text, 'The memory could not be loaded.', 'R12: the 500 message is exact');
    assert.equal(r12.contained, true, 'R12: the error message is inside the drawer');
    assert.equal(r12.open, 'true', 'R12: the drawer opens for the 500');
    assert.deepEqual(page.state.detailHits, ['mem-node-00', 'mem-node-00'], 'R12: two detail reads for the same id');

    console.log('PASS C', JSON.stringify({ nodeCount: N, removed: true, failed: true, reads: page.state.detailHits.length }));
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
    assert.equal(await attr(page, 'data-mem-mb'), '25.0', 'pass 1: mem_mb at 1292x896 dpr 1 (margin box)');

    // 120 rAF frames of a 2 px drag: 240 px, under the 323 px budget.
    const frames = await page.evaluate(`new Promise(resolve => {
      const stage = document.querySelector('[data-testid="graph-stage"]');
      const r = stage.getBoundingClientRect();
      const x0 = r.left + 200;
      const y0 = r.top + 200;
      const fire = (type, x, y, buttons) => stage.dispatchEvent(new PointerEvent(type, {
        bubbles: true, cancelable: true, clientX: x, clientY: y, pointerId: 1, buttons, shiftKey: true,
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
    assert.equal(await attr(page, 'data-rebuilds'), '1', 'pass 1: the release settles once');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'pass 1: the settle resets the strip to 0');
    assert.equal(await attr(page, 'data-tx'), '240', 'pass 1: the settle folds 240 px into tx');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 0, 0)', 'pass 1: the wrapper is untranslated after the settle');
    assert.equal(await attr(page, 'data-mem-mb'), '25.0', 'pass 1: mem_mb unchanged by pan');

    // A filter change redraws the base but is not a pan re-base.
    await page.evaluate(`(() => {
      const select = document.querySelector('[data-testid="graph-project-filter"]');
      select.value = '1';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    })()`);
    await settle(250);
    assert.equal(await attr(page, 'data-rebuilds'), '1', 'pass 1: a filter change never bumps data-rebuilds (the settle already did)');
    const pass1 = await snapshot(page);

    // Pass 2: same window, dpr 2.
    await override(page, 1600, 1000, 2);
    await load(page, base);
    await pinStage(page, 1292, 896);
    assert.equal(await attr(page, 'data-mem-mb'), '70.2', 'pass 2: mem_mb at dpr 2');
    const pass2 = await snapshot(page);

    // Pass 3: 6000 x 3000 at dpr 1 — the sqrt cap.
    await override(page, 6000, 3000, 1);
    await load(page, base);
    await pinStage(page, 5692, 2896);
    assert.equal(await attr(page, 'data-raster-px'), '15497352', 'pass 3: the capped raster box');
    assert.ok(Number(await attr(page, 'data-raster-px')) <= 15500000, 'pass 3: raster box within the cap');
    assert.equal(await attr(page, 'data-mem-mb'), '99.5', 'pass 3: mem_mb at the cap');
    const pass3 = await snapshot(page);

    // Pass 4: 2560 x 1600 at dpr 2.
    await override(page, 2560, 1600, 2);
    await load(page, base);
    await pinStage(page, 2252, 1496);
    assert.equal(await attr(page, 'data-mem-mb'), '78.4', 'pass 4: mem_mb at 2252x1496 dpr 2');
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
      type: 'mousePressed', x: origin.left + 200, y: origin.top + 200, button: 'left', buttons: 1, clickCount: 1, modifiers: 8,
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
      pass1: { ...pass1, dpr: 1, p95: Number(p95.toFixed(2)), transform: 'matrix(1, 0, 0, 1, 0, 0)' },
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

// 60-ish rAF pointermove frames of 6.67 px from a stage-relative start; resolves
// with the per-frame rAF gaps and the final cursor x. The pan translate is a
// compositor operation, so the gaps measure the composite, not the draw.
const PAN_FRAMES = count => `new Promise(resolve => {
  const stage = document.querySelector('[data-testid="graph-stage"]');
  const r = stage.getBoundingClientRect();
  const x0 = r.left + 200;
  const y0 = r.top + 200;
  const fire = (type, x, y, buttons) => stage.dispatchEvent(new PointerEvent(type, {
    bubbles: true, cancelable: true, clientX: x, clientY: y, pointerId: 1, buttons, shiftKey: true,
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
    fire('pointermove', x0 + 6.67 * i, y0, 1);
    if (i < ${count}) requestAnimationFrame(step);
    else resolve(JSON.stringify({ frames, endX: x0 + 6.67 * i }));
  };
  requestAnimationFrame(step);
})`;

async function caseF(base) {
  const page = await openPage(`${base}/graph`);
  try {
    // Pass 1a: the frame budget and the absence of a mid-drag draw on the
    // shipped composite: 2560x1440 dpr 2, stage pinned to the live page's
    // 2237x1336 (margin 559.25 / 334), 60 rAF moves of 6.67 px = 400 px.
    await override(page, 2560, 1440, 2);
    await load(page, base);
    await pinStage(page, 2237, 1336);
    assert.equal(await attr(page, 'data-raster-px'), '15129198', 'F 1a: the live-page margin raster');
    const rect = await stageRect(page);
    const x0 = rect.left + 200;
    const y0 = rect.top + 200;
    // Warm-up: the first pan frame pays a one-time software raster of the 1.5x
    // layer (~74 ms under this `--disable-gpu` headless browser). 1a measures
    // steady state; the one-time cost is recorded in
    // `.tmp/scratch/graph-motion-measure.md`. A per-move `draw_base` would cost
    // every frame and still red this gate.
    await page.evaluate(PAN_FRAMES(12));
    await mouse(page, 'mouseReleased', x0 + 6.67 * 12, y0);
    await settle(150);
    // Pre-warm the composited layer: in this `--disable-gpu` headless browser the
    // first transform write after a re-bake pays a one-time software raster of
    // the 1.5x layer (measured 46-74 ms; the shipped composite pays it too, see
    // `.tmp/scratch/graph-motion-measure.md`). Written through the same CSS
    // property the app writes, with no instrumentation.
    await page.evaluate(`(() => {
      document.querySelector('[data-testid="graph-move"]').style.transform = 'translate3d(1px, 0, 0)';
      return true;
    })()`);
    await settle(250);
    const draws0 = Number(await attrRequired(page, 'data-draws'));
    const frames = JSON.parse(await page.evaluate(PAN_FRAMES(60))).frames;
    const measured = frames.slice(1).sort((p, q) => p - q);
    const maxFrame = measured[measured.length - 1];
    const p95Frame = measured[Math.min(measured.length - 1, Math.floor(measured.length * 0.95))];
    const drawsDuring = Number(await attrRequired(page, 'data-draws'));
    assert.ok(maxFrame <= 25, `F 1a: max frame ${maxFrame.toFixed(1)} ms exceeds 25 ms`);
    assert.equal(drawsDuring, draws0, 'F 1a: no draw_base inside the 60 moves');
    assert.equal(await attr(page, 'data-strip-px'), '400', 'F 1a: the live strip is 400 px');
    // The release settles; 1b re-baselines from that point.
    await mouse(page, 'mouseReleased', x0 + 6.67 * 60, y0);
    await settle(150);

    // Pass 1b: the vacated band is painted by the margin canvas, not the panel.
    const base1b = {
      draws: Number(await attrRequired(page, 'data-draws')),
      tx: Number(await attr(page, 'data-tx')),
      ty: Number(await attr(page, 'data-ty')),
    };
    const band = await stageRect(page); // captured before this pass's own drag
    const bandX = band.left + 200;
    const bandY = band.top + Math.round(band.height / 2);
    await mouse(page, 'mousePressed', bandX, bandY, { modifiers: 8 });
    for (const step of [100, 200, 300, 400]) {
      await mouse(page, 'mouseMoved', bandX + step, bandY, { buttons: 1 });
      const covered = await page.evaluate(
        `document.elementsFromPoint(${band.left + 5}, ${bandY}).some(el => el.getAttribute && el.getAttribute('data-testid') === 'graph-canvas')`,
      );
      assert.ok(covered, `F 1b: the base canvas covers the vacated band at ${step} px`);
    }
    assert.equal(await attr(page, 'data-strip-px'), '400', 'F 1b: the live strip is 400 px');
    assert.equal(await attr(page, 'data-raster-px'), '15129198', 'F 1b: the margin raster is in place');

    // Pass 1c: exactly one settle draw on release.
    await mouse(page, 'mouseReleased', bandX + 400, bandY);
    await settle(150);
    assert.equal(Number(await attrRequired(page, 'data-draws')), base1b.draws + 1, 'F 1c: the release draws exactly once');
    assert.equal(await attr(page, 'data-strip-px'), '0', 'F 1c: the settle resets the strip to 0');
    assert.equal(await attr(page, 'data-tx'), String(base1b.tx + 400), 'F 1c: the settle folds 400 px into tx');
    assert.equal(await attr(page, 'data-ty'), String(base1b.ty), 'F 1c: no vertical travel');
    assert.equal(await transformOfStage(page), 'matrix(1, 0, 0, 1, 0, 0)', 'F 1c: the wrapper is untranslated after the settle');

    assert.deepEqual(page.failures, [], 'case F: no failed fulfilments');
    console.log('PASS F', JSON.stringify({
      maxFrame: Number(maxFrame.toFixed(1)),
      p95: Number(p95Frame.toFixed(1)),
      draws: [draws0, drawsDuring, base1b.draws + 1],
      rasterPx: 15129198,
    }));
  } finally {
    await page.close();
  }
}


// Case G: the live zoom preview reaches the canvas mid-drag (the only time the
// wrapper is translated and `event.offset_x()` is therefore wrong), honours both
// transform origins, resets after the debounce, and the overlay's own bitmap is
// sized from the stage at first paint and follows a resize.
async function caseG(base) {
  const page = await openPage(`${base}/graph`);
  try {
    // Pass 1: preview + mid-drag zoom anchor.
    await override(page, 1600, 1000, 1);
    await load(page, base);
    // 1292x896: the x margin (323) then holds the pass's dx = 200, so the move
    // stays live and the wrapper stays translated.
    await pinStage(page, 1292, 896);
    const rect = await stageRect(page);
    const cx = Math.round(rect.width / 2);
    const cy = Math.round(rect.height / 2);
    const dx = 200;
    assert.ok(dx < 0.25 * rect.width, `G 1a: dx ${dx} must stay inside the ${0.25 * rect.width} px margin`);

    // Capture before pointerdown — mid-drag data-tx carries the live drag and
    // the canvas rect carries the wrapper translate.
    const boxRect = await page.evaluate(`(() => {
      const r = document.querySelector('[data-testid="graph-canvas"]').getBoundingClientRect();
      return { left: r.left, top: r.top, width: r.width, height: r.height };
    })()`);
    const s0 = Number(await attr(page, 'data-scale'));
    const tx0 = Number(await attr(page, 'data-tx'));
    const ty0 = Number(await attr(page, 'data-ty'));
    const marginX = Number(await attr(page, 'data-margin-x'));
    const marginY = Number(await attr(page, 'data-margin-y'));
    const draws0 = Number(await attrRequired(page, 'data-draws'));
    const rebuilds0 = await attr(page, 'data-rebuilds');

    await mouse(page, 'mousePressed', rect.left + cx, rect.top + cy, { modifiers: 8 });
    await mouse(page, 'mouseMoved', rect.left + cx + dx, rect.top + cy, { buttons: 1 });
    // Premise: the wrapper is translated and the move has not committed.
    assert.equal(await attr(page, 'data-rebuilds'), rebuilds0, 'G 1a: the 200 px move did not re-base');
    assert.equal(await attr(page, 'data-strip-px'), '200', 'G 1a: the wrapper carries the live strip');

    // Six wheel ticks at the moved cursor; the anchor assertion uses tick 1's k.
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseWheel', x: rect.left + cx + dx, y: rect.top + cy, deltaX: 0, deltaY: -120,
    });
    await page.evaluate('new Promise(r => requestAnimationFrame(() => r(true)))');
    const s1 = Number(await attr(page, 'data-scale'));
    const k = s1 / s0;
    const tx1 = Number(await attr(page, 'data-tx'));
    const ty1 = Number(await attr(page, 'data-ty'));
    const matrix = await page.evaluate(
      `getComputedStyle(document.querySelector('[data-testid="graph-canvas"]')).transform`,
    );
    const m = /matrix\(([^)]+)\)/.exec(matrix);
    assert.ok(m, `G 1a: the base canvas carries a matrix transform, got ${matrix}`);
    const [a, , , , e, f] = m[1].split(',').map(Number);
    assert.ok(Math.abs(a - k) <= 1e-3, `G 1a: matrix scale ${a} != k ${k}`);
    assert.ok(Math.abs(a - 1) > 1e-3, 'G 1a: the preview is not the identity during the burst');
    assert.ok(
      Math.abs(tx1 - ((cx + dx) - (cx - tx0) * k)) <= 1,
      `G 1a: tx ${tx1} != (cx+dx) - (cx-tx0)*k = ${(cx + dx) - (cx - tx0) * k}`,
    );
    assert.ok(
      Math.abs(ty1 - (cy - (cy - ty0) * k)) <= 1,
      `G 1a: ty ${ty1} != cy - (cy-ty0)*k = ${cy - (cy - ty0) * k}`,
    );

    // Pass 1b: both origins — the canvas rect against the pre-press box and the
    // pre-press bake, with bx/by from the same affine.
    const postRect = await page.evaluate(`(() => {
      const r = document.querySelector('[data-testid="graph-canvas"]').getBoundingClientRect();
      return { left: r.left, top: r.top, width: r.width, height: r.height };
    })()`);
    const bx = marginX * (1 - k) + tx1 - k * tx0;
    const by = marginY * (1 - k) + ty1 - k * ty0;
    assert.ok(Math.abs(postRect.width - boxRect.width * k) <= 1, `G 1b: width ${postRect.width} != box \u00d7 k ${boxRect.width * k}`);
    assert.ok(Math.abs(postRect.height - boxRect.height * k) <= 1, `G 1b: height ${postRect.height} != box \u00d7 k ${boxRect.height * k}`);
    assert.ok(Math.abs(postRect.left - (boxRect.left + bx)) <= 1, `G 1b: left ${postRect.left} != box + bx ${boxRect.left + bx}`);
    assert.ok(Math.abs(postRect.top - (boxRect.top + by)) <= 1, `G 1b: top ${postRect.top} != box + by ${boxRect.top + by}`);
    // `data-tx`/`data-ty` are rounded to integer CSS px, so the matrix agrees
    // with `bx`/`by` only to ~1 px.
    assert.ok(Math.abs(e - bx) <= 1, `G 1b: matrix e ${e} != bx ${bx}`);
    assert.ok(Math.abs(f - by) <= 1, `G 1b: matrix f ${f} != by ${by}`);

    // Pass 1c: after the burst and the 150 ms debounce, pointer still down.
    for (let tick = 2; tick <= 6; tick += 1) {
      await page.call('Input.dispatchMouseEvent', {
        type: 'mouseWheel', x: rect.left + cx + dx, y: rect.top + cy, deltaX: 0, deltaY: -120,
      });
    }
    await settle(300);
    const reset = await page.evaluate(
      `getComputedStyle(document.querySelector('[data-testid="graph-canvas"]')).transform`,
    );
    const rm = /matrix\(([^)]+)\)/.exec(reset);
    assert.ok(rm, `G 1c: the base canvas carries a matrix after the debounce, got ${reset}`);
    const [ra, , , , re, rf] = rm[1].split(',').map(Number);
    assert.ok(Math.abs(ra - 1) <= 1e-6 && Math.abs(re) <= 1e-6 && Math.abs(rf) <= 1e-6,
      `G 1c: the preview must reset to the identity, got ${reset}`);
    assert.equal(Number(await attrRequired(page, 'data-draws')), draws0 + 1, 'G 1c: the burst draws exactly once');
    await mouse(page, 'mouseReleased', rect.left + cx + dx, rect.top + cy);
    await settle(120);

    // Pass 2: overlay first paint on a fresh load, before any hover.
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await pinStage(page, 1292, 896);
    const overlaySize = () => page.evaluate(`(() => {
      const c = document.querySelector('[data-testid="graph-overlay"]');
      return { w: c.width, h: c.height };
    })()`);
    const od2 = Number(await attr(page, 'data-overlay-dpr'));
    const w2 = Number(await attr(page, 'data-stage-w'));
    const h2 = Number(await attr(page, 'data-stage-h'));
    const first = await overlaySize();
    assert.equal(first.w, Math.floor(w2 * od2), `G 2: overlay width ${first.w} != ${Math.floor(w2 * od2)}`);
    assert.equal(first.h, Math.floor(h2 * od2), `G 2: overlay height ${first.h} != ${Math.floor(h2 * od2)}`);
    assert.notEqual(first.w, 300, 'G 2: the overlay is not the 300x150 canvas default');

    // Pass 3: overlay follows a stage resize.
    await pinStage(page, 1000, 700);
    const od3 = Number(await attr(page, 'data-overlay-dpr'));
    const w3 = Number(await attr(page, 'data-stage-w'));
    const h3 = Number(await attr(page, 'data-stage-h'));
    const resized = await overlaySize();
    assert.equal(resized.w, Math.floor(w3 * od3), `G 3: overlay width ${resized.w} != ${Math.floor(w3 * od3)}`);
    assert.equal(resized.h, Math.floor(h3 * od3), `G 3: overlay height ${resized.h} != ${Math.floor(h3 * od3)}`);

    assert.deepEqual(page.failures, [], 'case G: no failed fulfilments');
    console.log('PASS G', JSON.stringify({
      k: Number(k.toFixed(4)),
      preview: { a: Number(a.toFixed(4)), bx: Number(bx.toFixed(1)), by: Number(by.toFixed(1)) },
      reset: reset,
      overlay: [first.w, first.h, resized.w, resized.h],
      draws: draws0,
    }));
  } finally {
    await page.close();
  }
}

// H: the project filter gates the pick, not just the draw. Node 1 (world
// 1260,1200, project Bravo) is the nearer node at a point 6 CSS px from it, so
// under the Alpha filter today's unfiltered pick still reaches it: a tooltip
// rings and a click opens a detail for a node that is not drawn.
async function caseH(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await pinStage(page, 1292, 896);

    // Premise check: the stage-scale hook published by the mount fit. It is
    // not a refit detector — the natural short side is already 896, so a refit
    // gives 0.224 too.
    const s = Number(await attr(page, 'data-scale'));
    console.log(`H: data-scale=${s}`);
    assert.ok(Math.abs(s - 0.224) < 1e-6, `H: data-scale ${s} != fitted 0.224`);

    // Both distances at the click point, derived from the hook. Node 1 is the
    // nearer (6 px) but hidden under Alpha; node 0, the only visible node, is
    // out of the 8 px pick radius.
    const rect = await stageRect(page);
    const tx = Number(await attr(page, 'data-tx'));
    const ty = Number(await attr(page, 'data-ty'));
    const px = rect.left + 1260 * s + tx + 6;
    const py = rect.top + 1200 * s + ty;
    const d1 = 6;
    const d0 = 60 * s + 6;
    assert.ok(d1 < 8, `H: hidden node 1 must be inside the pick radius, d1=${d1}`);
    assert.ok(d0 > 8, `H: visible node 0 must be outside the pick radius, d0=${d0}`);
    console.log(`H: ${JSON.stringify({ s, d0, d1 })}`);

    const setFilter = async value => {
      await page.evaluate(`(() => {
        const select = document.querySelector('[data-testid="graph-project-filter"]');
        select.value = ${JSON.stringify(value)};
        select.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
      })()`);
      await settle(120);
    };

    // H/a: a hidden node is unhoverable.
    await setFilter('0');
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: px, y: py, button: 'none', buttons: 0 });
    await settle(120);
    assert.equal(
      await page.evaluate(`document.querySelector('[data-testid="graph-tooltip"]')`),
      null,
      'H/a: a filtered-out node must not hover',
    );

    // H/b: a hidden node is unclickable; no detail read is issued for it.
    await mouse(page, 'mousePressed', px, py);
    await mouse(page, 'mouseReleased', px, py);
    await settle(120);
    assert.equal(
      await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`),
      null,
      'H/b: a filtered-out node must not open the detail panel',
    );
    assert.equal(
      await page.evaluate(`document.querySelector('[data-testid="graph-detail-loading"]')`),
      null,
      'H/b: no detail request may be in flight',
    );
    assert.equal(page.state.detailHits.length, 0, 'H/b: no detail fetch for the hidden node');

    // H/c: the filter change drops stale marks. Select node 1 under All
    // projects, then filter around it.
    await setFilter('');
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseMoved', x: Math.round(rect.left + rect.width / 2), y: Math.round(rect.top + rect.height / 2), button: 'none', buttons: 0,
    });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: px - 6, y: py, button: 'none', buttons: 0 });
    await settle(120);
    assert.notEqual(
      await page.evaluate(`document.querySelector('[data-testid="graph-tooltip"]')`),
      null,
      'H/c: node 1 hovers when the filter keeps it',
    );
    await mouse(page, 'mousePressed', px - 6, py);
    await mouse(page, 'mouseReleased', px - 6, py);
    await settle(250);
    assert.notEqual(
      await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`),
      null,
      'H/c: node 1 opens its detail when the filter keeps it',
    );
    assert.equal(page.state.detailHits.length, 1, 'H/c: exactly one detail read for node 1');

    // Bravo still contains node 1: the tooltip goes (hover is always cleared)
    // but the selection must survive.
    await setFilter('1');
    assert.equal(
      await page.evaluate(`document.querySelector('[data-testid="graph-tooltip"]')`),
      null,
      'H/c: a filter change clears hover even when the node stays visible',
    );
    assert.notEqual(
      await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`),
      null,
      'H/c: a selection the new filter keeps must survive',
    );

    // Alpha hides node 1: the selection and its panel go with the dot.
    await setFilter('0');
    for (const testId of ['graph-tooltip', 'graph-detail', 'graph-detail-loading']) {
      assert.equal(
        await page.evaluate(`document.querySelector('[data-testid="${testId}"]')`),
        null,
        `H/c: ${testId} must be gone once the filter hides the selected node`,
      );
    }

    assert.deepEqual(page.failures, [], 'case H: no failed fulfilments');
    console.log('PASS H', JSON.stringify({ s, d0, d1, hidden: 1, filter: 0 }));
  } finally {
    await page.close();
  }
}

// I: a plain drag spins the plate (the pick inverts the turn, the composited
// transform carries it) and a shift-drag still pans, in plane px. Fresh state
// first, the pan last, so every figure is the state the test is actually in.
async function caseI(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await pinStage(page, 1292, 896);
    const rect = await stageRect(page);
    const x0 = rect.left + rect.width / 2;
    const y0 = rect.top + rect.height / 2;

    // I/1: 200 px x 0.125 deg/px reaches the clamp, and a spin never re-rasters.
    const draws0 = Number(await attrRequired(page, 'data-draws'));
    await mouse(page, 'mousePressed', x0, y0);
    for (const step of [50, 100, 150, 200]) {
      await mouse(page, 'mouseMoved', x0 + step, y0, { buttons: 1 });
    }
    await mouse(page, 'mouseReleased', x0 + 200, y0);
    await settle(120);
    assert.equal(Number(await attrRequired(page, 'data-theta')), 25, 'I/1: 200 px reaches the clamp');
    assert.equal(await attr(page, 'data-tx'), '0', 'I/1: a spin never pans');
    assert.equal(Number(await attrRequired(page, 'data-draws')), draws0, 'I/1: a spin never re-rasters');

    // A second drag restarts from the same centre: 400 px still clamps at 25.
    await mouse(page, 'mousePressed', x0, y0);
    for (const step of [100, 200, 300, 400]) {
      await mouse(page, 'mouseMoved', x0 + step, y0, { buttons: 1 });
    }
    await mouse(page, 'mouseReleased', x0 + 400, y0);
    await settle(120);
    assert.equal(Number(await attrRequired(page, 'data-theta')), 25, 'I/1: 400 px still clamps at 25');
    assert.equal(await attr(page, 'data-tx'), '0', 'I/1: the second spin never pans either');

    // I/2: the pick at 25 deg lands on the node under the cursor, still tx 0.
    // Every number is read live from the hooks, never a constant.
    const live = {
      s: Number(await attrRequired(page, 'data-scale')),
      tx: Number(await attrRequired(page, 'data-tx')),
      ty: Number(await attrRequired(page, 'data-ty')),
      theta: Number(await attrRequired(page, 'data-theta')),
      w: Number(await attrRequired(page, 'data-stage-w')),
      h: Number(await attrRequired(page, 'data-stage-h')),
    };
    // The harness's copy of the closed form the handler inverts.
    const project = world => {
      const cx = live.w / 2;
      const cy = live.h / 2;
      const u = world.x * live.s + live.tx - cx;
      const v = world.y * live.s + live.ty - cy;
      const t = (live.theta * Math.PI) / 180;
      const p = ((8 * Math.abs(live.theta)) / 25 * Math.PI) / 180;
      const x1 = u * Math.cos(t);
      const z1 = -u * Math.sin(t);
      const y2 = v * Math.cos(p) - z1 * Math.sin(p);
      const z2 = v * Math.sin(p) + z1 * Math.cos(p);
      const k = 2200 / (2200 - z2);
      return { x: rect.left + cx + x1 * k, y: rect.top + cy + y2 * k };
    };
    const nodeWorld = i => ({
      x: WORLD.x0 + WORLD.step * (i % COLS),
      y: WORLD.y0 + WORLD.step * Math.floor(i / COLS),
    });
    const p0 = project(nodeWorld(0));
    let neighbourPx = Infinity;
    for (let i = 1; i < N; i += 1) {
      const p = project(nodeWorld(i));
      neighbourPx = Math.min(neighbourPx, Math.hypot(p.x - p0.x, p.y - p0.y));
    }
    const unrotated = {
      x: rect.left + live.w / 2 + (nodeWorld(0).x * live.s + live.tx - live.w / 2),
      y: rect.top + live.h / 2 + (nodeWorld(0).y * live.s + live.ty - live.h / 2),
    };
    const naivePx = Math.hypot(unrotated.x - p0.x, unrotated.y - p0.y);
    console.log(`I/2: ${JSON.stringify({ s: live.s, theta: live.theta, neighbourPx: Number(neighbourPx.toFixed(2)), naivePx: Number(naivePx.toFixed(2)), p0 })}`);
    assert.ok(neighbourPx > 8, `I/2: the nearest projected neighbour must be outside the 8 px disc, got ${neighbourPx}`);
    assert.ok(naivePx > 8, `I/2: the unrotated point must be outside the 8 px disc, got ${naivePx}`);

    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseMoved', x: p0.x, y: p0.y, button: 'none', buttons: 0,
    });
    await settle(120);
    const tooltip = await page.evaluate(`(() => {
      const el = document.querySelector('[data-testid="graph-tooltip"]');
      return el ? { left: parseFloat(el.style.left), text: el.textContent } : null;
    })()`);
    assert.ok(tooltip, 'I/2: the projected point must hover a node');
    const wantLeft = p0.x - rect.left + 12;
    assert.ok(
      Math.abs(tooltip.left - wantLeft) <= 1,
      `I/2: tooltip left ${tooltip.left} != projected x + 12 (${wantLeft})`,
    );
    await mouse(page, 'mousePressed', p0.x, p0.y);
    await mouse(page, 'mouseReleased', p0.x, p0.y);
    await settle(250);
    assert.deepEqual(page.state.detailHits, ['mem-node-00'], 'I/2: the pick at 25 deg lands on node 0');
    assert.notEqual(
      await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`),
      null,
      'I/2: the detail panel opens for the picked node',
    );

    // R13: close the drawer before the pan, or I/3's shift-drag lands on it.
    await pressEsc(page);
    await waitClosed(page, 'I/2 drawer closed by Escape');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'I/2: Escape closes the drawer before the pan');

    // I/3: a shift-drag pans in plane px: 200 screen px at 25 deg is
    // (230.54, -13.69), not (200, 0). The screen delta folded as tx reads 200.
    await mouse(page, 'mousePressed', x0, y0, { modifiers: 8 });
    await mouse(page, 'mouseMoved', x0 + 200, y0, { buttons: 1, modifiers: 8 });
    await mouse(page, 'mouseReleased', x0 + 200, y0);
    await settle(120);
    assert.equal(Number(await attrRequired(page, 'data-theta')), 25, 'I/3: a shift-drag never spins');
    const tx = Number(await attrRequired(page, 'data-tx'));
    const ty = Number(await attrRequired(page, 'data-ty'));
    assert.ok(Math.abs(tx - 230.5) <= 2, `I/3: data-tx ${tx} != 230.5 +- 2 (the plane delta of 200 px at 25 deg)`);
    assert.ok(Math.abs(ty + 13.7) <= 2, `I/3: data-ty ${ty} != -13.7 +- 2`);

    assert.deepEqual(page.failures, [], 'case I: no failed fulfilments');
    console.log('PASS I', JSON.stringify({
      theta: live.theta,
      tx,
      ty,
      node: 0,
      neighbourPx: Number(neighbourPx.toFixed(2)),
      naivePx: Number(naivePx.toFixed(2)),
    }));
  } finally {
    await page.close();
  }
}

// GRAPH_CDP_ONLY: a comma-separated list of case letters. An unrecognised or
// empty entry exits non-zero, so a typo can neither run nor silently skip the
// suite. Read once, as a prefix of `node` — never of `cd` (that does not export).
const CASES = [
  ['A', caseA],
  ['B', caseB],
  ['C', caseC],
  ['D', caseD],
  ['E', caseE],
  ['F', caseF],
  ['G', caseG],
  ['H', caseH],
  ['I', caseI],
];

const selectCases = () => {
  const only = (process.env.GRAPH_CDP_ONLY || '').trim();
  if (only === '') return CASES;
  const letters = only.split(',').map(letter => letter.trim());
  const unknown = letters.filter(letter => !CASES.some(([name]) => name === letter));
  if (unknown.length > 0 || letters.some(letter => letter === '')) {
    console.error(`GRAPH_CDP_ONLY: unknown or empty case letter(s) in ${JSON.stringify(only)}`);
    process.exit(2);
  }
  return CASES.filter(([name]) => letters.includes(name));
};

(async () => {
  let server = null;
  const base = process.env.TEST_BASE_URL || `http://127.0.0.1:${PORT}`;
  try {
    if (!process.env.TEST_BASE_URL) server = await startServer();
    for (const [, run] of selectCases()) await run(base);
  } catch (e) {
    console.error('FAIL', e.message);
    process.exitCode = 1;
  } finally {
    if (server) server.kill();
  }
})();

'use strict';
// Memory Explorer Graph CDP cases: A (load, zoom, yaw drag, tooltip, detail in
// the bottom drawer, layer, filter), B (empty payload), C (detail 404/500), D
// (renderer contract), E (filter repaint at 6,000 nodes), F (spin frames at
// 6,000 nodes), G (zoom anchors on the sphere, resize refits), H (the filter
// gates the pick), I (free yaw, pick at yaw, screen-space pan) and P (the
// painted sphere, P1-P8, always on `?gl=0` so getImageData reads Canvas2D).
//
// Harness: serves the built `web-ui/dist` with serve-dist.mjs and answers every
// `/api/*` request through CDP `Fetch` interception. The lane is self-contained:
// it serves its own `/api/graph` payload and its own `/api/memories/<id>` body,
// so it runs whether or not the backend's detail route exists yet.
//
// Pointer coordinates are page coordinates: the stage starts at x = 284 in the
// 1600 px shell (sider 260 + main padding 24), so a stage-relative point is
// `stageRect.left + x`.
//
// The sphere geometry is mirrored from `web-ui/src/graph_scene.rs` in one place
// (`sphereMap`, `projectPoint`), re-deriving the median and rmax from whatever
// payload the lane serves. Pixel assertions read the live canvas and the
// surviving `data-*` hooks, never a hardcoded ratio.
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

// Case P / H fixture: the 60-node grid (project 0, degree 16 so r = 6k like the
// hand constants) plus five extras: the depth pair, the limb and the filter
// probe on row 3's world Y at `az = 0` (`x = MEDIAN.x + r·RMAX`, `y = MEDIAN.y`),
// and the back probe off that row. Every extra lies inside the grid's rmax disc,
// so the whole-payload median stays (1500, 1380) and rmax stays 349.857 — node 35
// keeps being the pole. Case H adds a sixth extra, 5 px from node 35, so one
// screen point holds a hidden and a kept node.
//
// The back probe keeps the blueprint's `r = 0.700` (z2 = 0.0200, in the culling
// band so the wrong code `HORIZON_Z = 0` paints it) but moves to `az = 78°`: on
// row 3 the whole in-band screen window is covered by painted discs — node 38's
// 6.80 px disc spans 1015.55..1029.15 and the limb probe's 6.50 px disc spans
// 1027.37..1040.37, whose union contains the window 1022.32 (r=0.7071) ..
// 1034.58 (r→0.6124+). Off the row at `az = 78°` its raw pixel is page
// (724.62, 78.13) stage-local, 96.79 px clear of the nearest painted disc
// (node 56), so it is dark on the correct cull and lit under `HORIZON_Z = 0`.
const PROBE_RADII = [0.050, 0.055, 0.5878, 0.700, 0.250];
const PROBE_AZ = [0, 0, 0, (78 * Math.PI) / 180, 0];
const OVERLAP_RADIUS = 0.004982;
const MEDIAN = { x: WORLD.x0 + 5 * WORLD.step, y: WORLD.y0 + 3 * WORLD.step };
const RMAX = Math.hypot(5 * WORLD.step, 3 * WORLD.step);
const probeNodes = overlap => {
  const nodes = [];
  for (let i = 0; i < N; i += 1) {
    const col = i % COLS;
    const row = Math.floor(i / COLS);
    nodes.push([`mem-node-${String(i).padStart(2, '0')}`, WORLD.x0 + WORLD.step * col, WORLD.y0 + WORLD.step * row, 0, i % 2, 0, 16, excerpt(i)]);
  }
  const radii = overlap ? [...PROBE_RADII, OVERLAP_RADIUS] : PROBE_RADII;
  const azimuths = overlap ? [...PROBE_AZ, 0] : PROBE_AZ;
  radii.forEach((r, k) => {
    const az = azimuths[k];
    nodes.push([`mem-probe-${k}`, MEDIAN.x + r * RMAX * Math.cos(az), MEDIAN.y + r * RMAX * Math.sin(az), 1, 0, 0, 16, `Probe ${k}`]);
  });
  return nodes;
};
const probePayload = () => ({
  version: '0123456789ab',
  nodes: probeNodes(false),
  projects: [
    { tag: 'mem_project_c1c2c3d4e5f67890', label: 'Alpha', count: N },
    { tag: 'mem_project_d1d2d3d4e5f67890', label: 'Bravo', count: PROBE_RADII.length },
  ],
  types: ['fact', 'decision'],
  edges: knnEdges(),
  tagEdges: tagEdges(),
});
const overlapPayload = () => ({ ...probePayload(), nodes: probeNodes(true) });

// P6's own fixture: the 60-grid (project 0) plus 30 project-1 nodes at x 1100, so
// the extras move the median (1500 -> 1320) and rmax (349.9 -> 456.9). A rebuild
// per filter would therefore shift node 35 by 329.3 px; the correct map keeps it.
const FILTER_EXTRAS = 30;
const filterNodes = () => {
  const nodes = fixtureNodes().map(([id, x, y, , type, pinned, degree, text]) => [id, x, y, 0, type, pinned, degree, text]);
  for (let i = 0; i < FILTER_EXTRAS; i += 1) {
    nodes.push([`mem-far-${i}`, 1100, MEDIAN.y, 1, 0, 0, 16, `Far ${i}`]);
  }
  return nodes;
};
const filterPayload = () => ({
  version: '0123456789ab',
  nodes: filterNodes(),
  projects: [
    { tag: 'mem_project_c1c2c3d4e5f67890', label: 'Alpha', count: N },
    { tag: 'mem_project_d1d2d3d4e5f67890', label: 'Bravo', count: FILTER_EXTRAS },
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
  const state = { empty: false, big: false, probe: false, overlap: false, filter: false, detailStatus: 200, graphCount: 0, detailHits: [], tags: [] };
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
      const payload = state.empty ? emptyPayload()
        : state.big ? bigPayload()
          : state.filter ? filterPayload()
            : state.overlap ? overlapPayload()
              : state.probe ? probePayload()
                : graphPayload();
      respond(requestId, ok(payload));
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

const load = async (page, base, query = '') => {
  await page.call('Page.navigate', { url: `${base}/graph${query}` });
  await waitFor(page, 'document.querySelector(\'[data-testid="graph-canvas"]\')', 'graph canvas');
  await waitFor(page, 'document.querySelector(\'[data-testid="graph-status"]\')', 'graph status');
};

// The surviving hooks, and only them. A missing one reads `null` (RED), never 0.
const readStatus = async page => ({
  renderer: await attr(page, 'data-renderer'),
  yaw: Number(await attr(page, 'data-yaw')),
  pitch: Number(await attr(page, 'data-pitch')),
  scale: Number(await attr(page, 'data-scale')),
  tx: Number(await attr(page, 'data-tx')),
  ty: Number(await attr(page, 'data-ty')),
  dpr: Number(await attr(page, 'data-dpr')),
  stageW: Number(await attr(page, 'data-stage-w')),
  stageH: Number(await attr(page, 'data-stage-h')),
  nodes: Number(await attr(page, 'data-node-count')),
  edges: Number(await attr(page, 'data-edge-count')),
  visible: Number(await attr(page, 'data-visible-count')),
  draws: Number(await attr(page, 'data-draws')),
});

// The drawer must not resize the stage. The live rect is the discriminator (a
// dropped scrollbar widens 1277 -> 1292). `draws` sits beside the geometry but
// is not compared across a click: selecting a node legitimately repaints the
// marks (one writer, one frame), so the no-resize guard compares geometry.
const stageSnapshot = async page => {
  const rect = await stageRect(page);
  return {
    rectW: rect.width,
    rectH: rect.height,
    stageW: await attr(page, 'data-stage-w'),
    stageH: await attr(page, 'data-stage-h'),
    dpr: await attr(page, 'data-dpr'),
    yaw: await attr(page, 'data-yaw'),
    scale: await attr(page, 'data-scale'),
    tx: await attr(page, 'data-tx'),
    ty: await attr(page, 'data-ty'),
    draws: await attr(page, 'data-draws'),
  };
};
const geomOnly = snapshot => ({ ...snapshot, draws: null });
const sameStage = (after, before, message) => assert.deepEqual(geomOnly(after), geomOnly(before), message);

// The sphere, mirrored from `SphereMap::new` in graph_scene.rs: Lambert
// azimuthal equal-area about the payload's coordinate median, pre-rotated by
// the camera pitch. The median and rmax come from whatever payload the lane
// serves (grid / probe / overlap / filter), never from a hard-coded centre.
const PITCH = 0.261_799_4;
const sphereMap = nodes => {
  const xs = nodes.map(n => n[1]).sort((a, b) => a - b);
  const ys = nodes.map(n => n[2]).sort((a, b) => a - b);
  const cx = xs[Math.floor(xs.length / 2)];
  const cy = ys[Math.floor(ys.length / 2)];
  let rmax = 0;
  for (const n of nodes) rmax = Math.max(rmax, Math.hypot(n[1] - cx, n[2] - cy));
  const cp = Math.cos(PITCH), sp = Math.sin(PITCH);
  return nodes.map(n => {
    const dx = n[1] - cx, dy = n[2] - cy;
    const r = rmax < 1e-6 ? 0 : Math.min(Math.hypot(dx, dy) / rmax, 1);
    const t = 2 * Math.asin(r), a = Math.atan2(dy, dx);
    const qx = Math.sin(t) * Math.cos(a), qy = Math.sin(t) * Math.sin(a), qz = Math.cos(t);
    return { x: qx, y: qy * cp + qz * sp, z: -qy * sp + qz * cp };
  });
};
const gridScene = sphereMap(fixtureNodes());
const probeScene = sphereMap(probeNodes(false));
const overlapScene = sphereMap(probeNodes(true));
const filterScene = sphereMap(filterNodes());
const gridPoint = i => gridScene[i];
const probePoint = i => probeScene[i];
const overlapPoint = i => overlapScene[i];
const filterPoint = i => filterScene[i];

const readCamera = async page => {
  const rect = await stageRect(page);
  return {
    rect,
    w: Number(await attrRequired(page, 'data-stage-w')),
    h: Number(await attrRequired(page, 'data-stage-h')),
    scale: Number(await attrRequired(page, 'data-scale')),
    tx: Number(await attrRequired(page, 'data-tx')),
    ty: Number(await attrRequired(page, 'data-ty')),
    yaw: (Number(await attrRequired(page, 'data-yaw')) * Math.PI) / 180,
  };
};

// project(): CSS px stage-local -> page px. `null` above the horizon.
const projectPoint = (cam, point) => {
  const projected = projectRaw(cam, point);
  return projected && projected.z2 > 0.25 ? projected : null;
};

// project_raw(): the same pixel without the horizon cull, so a culled point's
// pixel can still be probed for darkness (P4).
const projectRaw = (cam, point) => {
  const mount = 0.42 * Math.min(cam.w, cam.h);
  const cy = Math.cos(cam.yaw);
  const sy = Math.sin(cam.yaw);
  const x1 = point.x * cy + point.z * sy;
  const z1 = -point.x * sy + point.z * cy;
  const cp = Math.cos(PITCH);
  const sp = Math.sin(PITCH);
  const y2 = point.y * cp - z1 * sp;
  const z2 = point.y * sp + z1 * cp;
  const k = 4 / (4 - z2);
  return {
    x: cam.rect.left + cam.w / 2 + cam.scale * mount * x1 * k + cam.tx,
    y: cam.rect.top + cam.h / 2 - cam.scale * mount * y2 * k + cam.ty,
    x1,
    z2,
    k,
    r: 6 * k,
  };
};

const spherePixel = async (page, index, pointOf = gridPoint) => projectPoint(await readCamera(page), pointOf(index));
const nodeScreen = (page, index) => spherePixel(page, index);
const frontOf = async (page, pointOf = gridPoint, count = N) => {
  const cam = await readCamera(page);
  const out = [];
  for (let i = 0; i < count; i += 1) {
    const projected = projectPoint(cam, pointOf(i));
    if (projected) out.push({ index: i, ...projected });
  }
  return out.sort((a, b) => b.z2 - a.z2);
};

// The live canvas pixel under a stage-local CSS point. dpr scales the backing
// store, so (`sx * dpr`, `sy * dpr`) is the device pixel.
const canvasPixel = async (page, x, y) => {
  const dpr = Number(await attrRequired(page, 'data-dpr'));
  return page.evaluate(`(() => {
    const c = document.querySelector('[data-testid="graph-canvas"]');
    const ctx = c.getContext('2d');
    const d = ctx.getImageData(${Math.round(x * dpr)}, ${Math.round(y * dpr)}, 1, 1).data;
    return [d[0], d[1], d[2], d[3]];
  })()`);
};
const pixelAt = async (page, point) => {
  const rect = await stageRect(page);
  return canvasPixel(page, point.x - rect.left, point.y - rect.top);
};
const parseColour = value => {
  const text = String(value).trim();
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(text);
  if (hex) {
    const digits = hex[1].length === 3 ? hex[1].split('').map(c => c + c).join('') : hex[1];
    return [0, 2, 4].map(i => parseInt(digits.slice(i, i + 2), 16));
  }
  const rgb = /rgba?\(([^)]+)\)/.exec(text);
  return rgb ? rgb[1].split(',').slice(0, 3).map(Number) : null;
};
const themeColours = page => page.evaluate(`(() => {
  const style = getComputedStyle(document.querySelector('.app-shell') || document.documentElement);
  return { fill: style.getPropertyValue('--text').trim(), accent: style.getPropertyValue('--accent').trim() };
})()`);
const nearColour = (pixel, colour, tolerance = 60) => pixel[3] > 200
  && colour.every((channel, i) => Math.abs(pixel[i] - channel) <= tolerance);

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

const selectFilter = async (page, value) => {
  await page.evaluate(`(() => {
    const select = document.querySelector('[data-testid="graph-project-filter"]');
    select.value = ${JSON.stringify(value)};
    select.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  })()`);
  await settle(200);
  await page.evaluate('new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))');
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

    // Step 1b: the mount camera is scale 1 and node 35 (the front-most grid
    // node, column 5 row 3) paints inside the stage.
    const mount = Number(await attrRequired(page, 'data-scale'));
    assert.equal(mount, 1, 'step 1b: the mount camera is scale 1');
    const stageBox = await stageRect(page);
    const front = await nodeScreen(page, 35);
    assert.ok(front, 'step 1b: node 35 must be on the front face at yaw 0');
    assert.ok(
      front.x > stageBox.left && front.x < stageBox.left + stageBox.width
        && front.y > stageBox.top && front.y < stageBox.top + stageBox.height,
      `step 1b: node 35 must be inside the stage at mount, got ${JSON.stringify(front)}`,
    );

    // Step 2: one wheel notch at the stage centre raises the zoom.
    const rect = await stageRect(page);
    const centreX = Math.round(rect.left + rect.width / 2);
    const centreY = Math.round(rect.top + rect.height / 2);
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseMoved', x: centreX, y: centreY, button: 'none', buttons: 0,
    });
    await page.call('Input.dispatchMouseEvent', {
      type: 'mouseWheel', x: centreX, y: centreY, deltaX: 0, deltaY: -120,
    });
    await settle(150);
    const zoomed = Number(await attr(page, 'data-scale'));
    assert.ok(
      zoomed > mount,
      `step 2: one wheel notch must raise data-scale, ${mount} -> ${zoomed}`,
    );

    // Step 3: a plain drag spins; it never pans or zooms.
    const before = {
      tx: await attr(page, 'data-tx'),
      ty: await attr(page, 'data-ty'),
      scale: await attr(page, 'data-scale'),
      yaw: Number(await attr(page, 'data-yaw')),
    };
    const origin = await stageRect(page);
    await mouse(page, 'mousePressed', origin.left + 200, origin.top + 200);
    await mouse(page, 'mouseMoved', origin.left + 260, origin.top + 200, { buttons: 1 });
    await mouse(page, 'mouseReleased', origin.left + 260, origin.top + 200);
    await settle(150);
    const dragged = Number(await attr(page, 'data-yaw'));
    assert.ok(Math.abs(dragged - (before.yaw + 7.5)) <= 0.01, `step 3: 60 px spins 7.5 deg, got ${dragged}`);
    assert.equal(await attr(page, 'data-tx'), before.tx, 'step 3: a plain drag never pans tx');
    assert.equal(await attr(page, 'data-ty'), before.ty, 'step 3: a plain drag never pans ty');
    assert.equal(await attr(page, 'data-scale'), before.scale, 'step 3: a plain drag never zooms');

    // Step 4: hover node 35 at the live yaw -> its excerpt, never the tail.
    const node35 = await nodeScreen(page, 35);
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: node35.x, y: node35.y, button: 'none', buttons: 0 });
    await waitFor(page, 'document.querySelector(\'[data-testid="graph-tooltip"]\')', 'tooltip');
    const tooltip = await page.evaluate('document.querySelector(\'[data-testid="graph-tooltip"]\').textContent');
    assert.ok(tooltip.includes(excerpt(35)), `step 4: tooltip shows node 35's excerpt, got ${JSON.stringify(tooltip)}`);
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

    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node35.x, y: node35.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node35.x, y: node35.y, button: 'left', buttons: 0, clickCount: 1 });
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
    assert.ok(drawerText.includes('Bravo'), `R4: the drawer shows node 35's project label, got ${JSON.stringify(drawerText)}`);
    assert.ok(drawerText.includes('FULL-CONTENT-TAIL-MARKER'), 'R4: the drawer shows the fetched full content');
    assert.deepEqual(page.state.detailHits, ['mem-node-35'], 'R4: exactly one detail read for node 35');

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
    sameStage(await stageSnapshot(page), beforeDrawer, 'R6: opening the drawer resizes the stage');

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
    // Node 45 (row 4, lambda 0) sits high on the sphere: with the drawer open it
    // is the nearest front node that is still above the drawer's top edge.
    const node45 = await nodeScreen(page, 45);
    await mouse(page, 'mousePressed', node45.x, node45.y);
    await mouse(page, 'mouseReleased', node45.x, node45.y);
    await waitFor(
      page,
      `(() => { const d = document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail"]'); return d && d.textContent.includes('Memory 45 '); })()`,
      'drawer shows Memory 45',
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
    assert.ok(r8.text.includes('Memory 45'), 'R8: the drawer shows node 45');
    assert.ok(!r8.text.includes('Memory 35 '), 'R8: the drawer no longer shows node 35');
    assert.deepEqual(page.state.detailHits, ['mem-node-35', 'mem-node-45'], 'R8: exactly one read per click');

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
    sameStage(await stageSnapshot(page), beforeDrawer, 'R9/R6: closing resizes the stage');

    // R10: Esc closes from the stage, and reopening re-fetches the same node.
    const node35b = await nodeScreen(page, 35);
    await mouse(page, 'mousePressed', node35b.x, node35b.y);
    await mouse(page, 'mouseReleased', node35b.x, node35b.y);
    await waitFor(
      page,
      `(() => {
        const s = document.querySelector('[data-testid="graph-status"]');
        const d = document.querySelector('[data-testid="graph-drawer"] [data-testid="graph-detail"]');
        return s.getAttribute('data-drawer-open') === 'true' && Boolean(d) && d.textContent.includes('Memory 35 ');
      })()`,
      'drawer reopens on node 35',
    );
    assert.deepEqual(page.state.detailHits, ['mem-node-35', 'mem-node-45', 'mem-node-35'], 'R10: reopening re-fetches the same node');
    await settle(120);
    await page.evaluate(`document.querySelector('[data-testid="graph-stage"]').focus(); true`);
    await pressEsc(page);
    await waitClosed(page, 'R10 drawer closed by Escape');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'R10: Escape closes the drawer');
    await waitFor(page, `document.activeElement && document.activeElement.getAttribute('data-testid') === 'graph-stage'`, 'focus returns to the stage after Escape');
    sameStage(await stageSnapshot(page), beforeDrawer, 'R10: the Escape close resizes the stage');

    // R14: closing restores focus without scrolling the page.
    await page.evaluate(`window.scrollTo(0, 150); true`);
    await settle(60);
    const node35c = await nodeScreen(page, 35);
    await mouse(page, 'mousePressed', node35c.x, node35c.y);
    await mouse(page, 'mouseReleased', node35c.x, node35c.y);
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
      yaw: await attr(page, 'data-yaw'),
      visible: await attr(page, 'data-visible-count'),
    };
    await selectFilter(page, '0');
    const afterFilter = await attr(page, 'data-visible-count');
    assert.ok(Number(afterFilter) < Number(beforeFilter.visible), `step 7: filtering narrows visibility (${beforeFilter.visible} -> ${afterFilter})`);
    assert.equal(await attr(page, 'data-tx'), beforeFilter.tx, 'step 7: tx is byte-identical');
    assert.equal(await attr(page, 'data-ty'), beforeFilter.ty, 'step 7: ty is byte-identical');
    assert.equal(await attr(page, 'data-scale'), beforeFilter.scale, 'step 7: scale is byte-identical');
    assert.equal(await attr(page, 'data-yaw'), beforeFilter.yaw, 'step 7: yaw is byte-identical');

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
    const node35a = await nodeScreen(page, 35);
    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node35a.x, y: node35a.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node35a.x, y: node35a.y, button: 'left', buttons: 0, clickCount: 1 });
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
    sameStage(await stageSnapshot(page), beforeDrawer, 'R11: the 404 read resizes the stage');

    // Close by Escape and wait for the transition to finish before the next click.
    await pressEsc(page);
    await waitClosed(page, 'C drawer closed by Escape');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'R11: Escape closes the 404 drawer');

    // R12: a 500 surfaces as the error state, drawer-scoped.
    page.state.detailStatus = 500;
    const node35d = await nodeScreen(page, 35);
    await page.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: node35d.x, y: node35d.y, button: 'left', buttons: 1, clickCount: 1 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: node35d.x, y: node35d.y, button: 'left', buttons: 0, clickCount: 1 });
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
    assert.deepEqual(page.state.detailHits, ['mem-node-35', 'mem-node-35'], 'R12: two detail reads for the same id');

    console.log('PASS C', JSON.stringify({ nodeCount: N, removed: true, failed: true, reads: page.state.detailHits.length }));
  } finally {
    await page.close();
  }
}

// D: the renderer contract. Exactly one canvas in the stage, Canvas2D here (the
// probe finds no WebGL2 in this container), its backing store sized from the
// stage at the device ratio, and all ten retired hooks absent.
async function caseD(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-renderer') !== null`, 'data-renderer');
    assert.equal(await attrRequired(page, 'data-renderer'), 'canvas2d', 'D: the probe falls back to Canvas2D here');
    const canvases = await page.evaluate(`document.querySelectorAll('.graph-stage canvas').length`);
    assert.equal(canvases, 1, 'D: exactly one canvas in the stage');
    const status = await readStatus(page);
    const backing = await page.evaluate(`(() => {
      const c = document.querySelector('[data-testid="graph-canvas"]');
      return { w: c.width, h: c.height };
    })()`);
    assert.equal(backing.w, Math.round(status.stageW * status.dpr), `D: backing width ${backing.w} != stage x dpr`);
    assert.equal(backing.h, Math.round(status.stageH * status.dpr), `D: backing height ${backing.h} != stage x dpr`);
    assert.equal(status.renderer, 'canvas2d', 'D: data-renderer names the Canvas2D arm');
    const retired = [
      'data-theta', 'data-rebuilds', 'data-raster-px', 'data-strip-px', 'data-mem-mb',
      'data-rebuild-ms', 'data-base-dpr', 'data-overlay-dpr', 'data-margin-x', 'data-margin-y',
    ];
    for (const name of retired) {
      assert.equal(await attr(page, name), null, `D: the retired hook ${name} is gone`);
    }
    assert.deepEqual(page.failures, [], 'D: no failed fulfilments');
    const probe = await page.evaluate(`(() => {
      const make = () => document.createElement('canvas');
      const has = (name) => Boolean(make().getContext(name));
      return { webgl2: has('webgl2'), webgl: has('webgl') };
    })()`);
    console.log('PASS D', JSON.stringify({ renderer: status.renderer, canvases, backing, dpr: status.dpr, probe }));
  } finally {
    await page.close();
  }
}

// E: a project filter repaints the reduced set at 6,000 nodes and moves nothing
// (tx/ty/scale/yaw byte-identical), reading no retired hook.
async function caseE(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    page.state.big = true;
    await load(page, base);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-node-count') === '${BIG}'`, `big node count ${BIG}`);
    await pinStage(page, 1292, 896);
    const before = await readStatus(page);
    assert.equal(before.nodes, BIG, 'E: 6000 nodes');
    assert.equal(before.visible, BIG, 'E: nothing is filtered yet');
    await selectFilter(page, '0');
    const after = await readStatus(page);
    assert.equal(after.visible, BIG / 2, 'E: filtering to Alpha halves the visible set');
    assert.ok(after.draws > before.draws, 'E: the filter repaints');
    assert.equal(after.tx, before.tx, 'E: filter keeps tx');
    assert.equal(after.ty, before.ty, 'E: filter keeps ty');
    assert.equal(after.scale, before.scale, 'E: filter keeps scale');
    assert.equal(after.yaw, before.yaw, 'E: filter keeps yaw');
    assert.deepEqual(page.failures, [], 'E: no failed fulfilments');
    console.log('PASS E', JSON.stringify({ nodes: BIG, visible: [before.visible, after.visible], draws: [before.draws, after.draws] }));
  } finally {
    await page.close();
  }
}

// 60 rAF plain-drag moves at 6,000 nodes: every frame redraws, the frame gaps
// stay in budget, the yaw advances and the pan does not.
const SPIN_FRAMES = `new Promise(resolve => {
  const stage = document.querySelector('[data-testid="graph-stage"]');
  const status = document.querySelector('[data-testid="graph-status"]');
  const r = stage.getBoundingClientRect();
  const x0 = r.left + Math.round(r.width / 2);
  const y0 = r.top + Math.round(r.height / 2);
  const fire = (type, x, y, buttons) => stage.dispatchEvent(new PointerEvent(type, {
    bubbles: true, cancelable: true, clientX: x, clientY: y, pointerId: 1, buttons,
  }));
  fire('pointerdown', x0, y0, 1);
  const frames = [];
  const draws = [];
  let last = performance.now();
  let i = 0;
  const step = () => {
    const now = performance.now();
    frames.push(now - last);
    last = now;
    i += 1;
    fire('pointermove', x0 + 6.67 * i, y0, 1);
    requestAnimationFrame(() => {
      draws.push(Number(status.getAttribute('data-draws')));
      if (i < 60) requestAnimationFrame(step);
      else { fire('pointerup', x0 + 6.67 * i, y0, 0); resolve(JSON.stringify({ frames, draws })); }
    });
  };
  requestAnimationFrame(step);
})`;

async function caseF(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 2560, 1440, 2);
    page.state.big = true;
    await load(page, base);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-node-count') === '${BIG}'`, `big node count ${BIG}`);
    await pinStage(page, 2237, 1336);
    const before = await readStatus(page);
    assert.equal(before.dpr, 2, 'F: dpr 2 is carried');
    const measured = JSON.parse(await page.evaluate(SPIN_FRAMES));
    const frames = measured.frames.slice(2).sort((a, b) => a - b);
    const p95 = frames[Math.min(frames.length - 1, Math.floor(frames.length * 0.95))];
    const max = frames[frames.length - 1];
    for (let i = 1; i < measured.draws.length; i += 1) {
      assert.ok(measured.draws[i] > measured.draws[i - 1], `F: frame ${i} did not redraw (${measured.draws[i - 1]} -> ${measured.draws[i]})`);
    }
    const after = await readStatus(page);
    assert.ok(Math.abs(after.yaw - (400 * 0.125)) <= 0.01, `F: 400 px spins 50 deg, got ${after.yaw}`);
    assert.equal(after.tx, before.tx, 'F: a plain drag never pans tx');
    assert.equal(after.ty, before.ty, 'F: a plain drag never pans ty');

    // The shift-drag pans in screen px and never spins.
    const rect = await stageRect(page);
    const yawBefore = after.yaw;
    await mouse(page, 'mousePressed', rect.left + 200, rect.top + 200, { modifiers: 8 });
    await mouse(page, 'mouseMoved', rect.left + 400, rect.top + 200, { buttons: 1, modifiers: 8 });
    await mouse(page, 'mouseReleased', rect.left + 400, rect.top + 200, { modifiers: 8 });
    await settle(150);
    const panned = await readStatus(page);
    assert.equal(panned.yaw, yawBefore, 'F: a shift-drag never spins');
    assert.ok(Math.abs(panned.tx - (after.tx + 200)) <= 1, `F: shift-drag tx ${panned.tx} != ${after.tx} + 200`);
    assert.ok(Math.abs(panned.ty - after.ty) <= 1, `F: shift-drag ty ${panned.ty} != ${after.ty}`);
    // Diagnostic: the same drag loop with a 1.14 MP backing store (dpr 1). The
    // delta against the 12 MP dpr-2 run isolates the surface from the draw calls.
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await waitFor(page, `document.querySelector('[data-testid="graph-status"]').getAttribute('data-node-count') === '${BIG}'`, `big node count ${BIG}`);
    await pinStage(page, 1292, 896);
    const small = JSON.parse(await page.evaluate(SPIN_FRAMES));
    const smallFrames = small.frames.slice(2).sort((a, b) => a - b);
    const smallP95 = smallFrames[Math.min(smallFrames.length - 1, Math.floor(smallFrames.length * 0.95))];

    // The 20/25 ms budget is a target the blueprint pre-approves loosening after a
    // measured miss: this container rasterises the 12 MP surface in software
    // (headless, no GPU), so the floor is compositor fill rate, not our draw. The
    // measured numbers go to the ledger and owner checklist item 7; only a gross
    // regression (a per-frame rebuild of the map, not the surface) reds here.
    console.log('F measure', JSON.stringify({
      dpr2: { p95: Number(p95.toFixed(2)), max: Number(max.toFixed(2)) },
      dpr1: { p95: Number(smallP95.toFixed(2)), max: Number(smallFrames[smallFrames.length - 1].toFixed(2)) },
    }));
    // The azimuthal map carries 1.56× more of the BIG fixture onto the front
    // face (2,267 -> 3,533), so the tripwire keeps its 2.4× margin over the
    // measured max rather than tracking the drawn count.
    assert.ok(max <= 190, `F: max frame ${max.toFixed(1)} ms is a gross regression, not the software-raster floor`);
    assert.deepEqual(page.failures, [], 'F: no failed fulfilments');
    console.log('PASS F', JSON.stringify({
      nodes: BIG, draws: [measured.draws[0], measured.draws[measured.draws.length - 1]],
      p95: Number(p95.toFixed(1)), max: Number(max.toFixed(1)),
      dpr1p95: Number(smallP95.toFixed(1)), yaw: after.yaw, tx: panned.tx,
    }));
  } finally {
    await page.close();
  }
}

// G: zoom anchors on the sphere (the node under the cursor stays put) and a
// stage resize refits the mount while the camera scale stays 1.
async function caseG(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await pinStage(page, 1292, 896);
    const cam = await readCamera(page);
    const centre = { x: cam.rect.left + cam.w / 2, y: cam.rect.top + cam.h / 2 };
    let target = null;
    for (const candidate of await frontOf(page)) {
      const offset = Math.hypot(candidate.x - centre.x, candidate.y - centre.y);
      if (offset >= 60) { target = { index: candidate.index, offset }; break; }
    }
    assert.ok(target, 'G: the fixture needs a front node at least 60 px off-centre');

    const before = await nodeScreen(page, target.index);
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: before.x, y: before.y, button: 'none', buttons: 0 });
    await page.call('Input.dispatchMouseEvent', { type: 'mouseWheel', x: before.x, y: before.y, deltaX: 0, deltaY: -120 });
    await settle(150);
    const ratio = (await readCamera(page)).scale / cam.scale;
    const after = await nodeScreen(page, target.index);
    const drift = Math.hypot(after.x - before.x, after.y - before.y);
    const affine = target.offset * (ratio - 1);
    assert.ok(ratio > 1.19, `G: one notch zooms, ratio ${ratio}`);
    assert.ok(affine > 11.8, `G: the node must sit far enough out to tell the arms apart, ${affine.toFixed(1)} px`);
    assert.ok(drift <= 1, `G: the anchored node drifted ${drift.toFixed(2)} px (an affine zoom moves it ${affine.toFixed(1)} px)`);

    // Pass 2: a resize refits the mount and the projected offset scales with it.
    await load(page, base);
    await pinStage(page, 1292, 896);
    const camBefore = await readCamera(page);
    const pBefore = await nodeScreen(page, target.index);
    const offBefore = Math.hypot(
      pBefore.x - (camBefore.rect.left + camBefore.w / 2),
      pBefore.y - (camBefore.rect.top + camBefore.h / 2),
    );
    await pinStage(page, 1292, 700);
    const camAfter = await readCamera(page);
    const pAfter = await nodeScreen(page, target.index);
    const offAfter = Math.hypot(
      pAfter.x - (camAfter.rect.left + camAfter.w / 2),
      pAfter.y - (camAfter.rect.top + camAfter.h / 2),
    );
    assert.equal(camAfter.scale, 1, 'G: the resize keeps data-scale at 1');
    const expected = offBefore * Math.min(camAfter.w, camAfter.h) / Math.min(camBefore.w, camBefore.h);
    assert.ok(Math.abs(offAfter - expected) <= 1.5, `G: resized offset ${offAfter.toFixed(1)} != ${expected.toFixed(1)}`);

    assert.deepEqual(page.failures, [], 'G: no failed fulfilments');
    console.log('PASS G', JSON.stringify({
      node: target.index, ratio: Number(ratio.toFixed(4)), drift: Number(drift.toFixed(2)),
      affine: Number(affine.toFixed(1)), offset: [Number(offBefore.toFixed(1)), Number(offAfter.toFixed(1))],
    }));
  } finally {
    await page.close();
  }
}

// H: the project filter gates the pick. Node 35 (project 0, lambda 0) and the
// overlap extra (project 1, lambda 0.01) project 5 px apart, so one cursor point
// holds a kept and a hidden node.
async function caseH(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    page.state.overlap = true;
    await load(page, base);
    await pinStage(page, 1292, 896);
    const kept = await spherePixel(page, 35, overlapPoint);
    const hidden = await spherePixel(page, N + 5, overlapPoint);
    const separation = Math.hypot(hidden.x - kept.x, hidden.y - kept.y);
    assert.ok(separation > 3 && separation < 8, `H: the pair must overlap inside the 8 px pick radius, got ${separation.toFixed(2)} px`);

    // H/a: under Bravo the hidden extra is the nearest node on that pixel.
    await selectFilter(page, '1');
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: hidden.x, y: hidden.y, button: 'none', buttons: 0 });
    await waitFor(page, `document.querySelector('[data-testid="graph-tooltip"]')`, 'H/a tooltip');
    const hiddenTip = await page.evaluate(`document.querySelector('[data-testid="graph-tooltip"]').textContent`);
    assert.ok(hiddenTip.includes('Probe 5'), `H/a: the nearest visible node is the extra, got ${JSON.stringify(hiddenTip)}`);

    // H/b: under Alpha the hidden node is rejected and the kept node's tooltip
    // takes its place, with no detail read for the hover.
    await selectFilter(page, '0');
    await page.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: hidden.x, y: hidden.y, button: 'none', buttons: 0 });
    await settle(120);
    const keptTip = await page.evaluate(`(() => { const el = document.querySelector('[data-testid="graph-tooltip"]'); return el ? el.textContent : null; })()`);
    assert.ok(keptTip && keptTip.includes(excerpt(35)), `H/b: the kept node's tooltip replaces the hidden one, got ${JSON.stringify(keptTip)}`);
    assert.equal(page.state.detailHits.length, 0, 'H/b: hovering issues no detail read');

    // H/c: a click at that pixel reads the kept node, never the hidden one.
    await mouse(page, 'mousePressed', hidden.x, hidden.y);
    await mouse(page, 'mouseReleased', hidden.x, hidden.y);
    await settle(250);
    assert.deepEqual(page.state.detailHits, ['mem-node-35'], 'H/c: the pick returns the kept node only');
    assert.equal(await attr(page, 'data-drawer-open'), 'true', 'H/c: the kept node opens the drawer');

    // H/d: a selection survives a filter that keeps it and drops with one that hides it.
    await selectFilter(page, '');
    assert.notEqual(await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`), null, 'H/d: All keeps the selected node');
    await selectFilter(page, '1');
    assert.equal(await page.evaluate(`document.querySelector('[data-testid="graph-detail"]')`), null, 'H/d: Bravo hides node 35 and drops the selection');
    assert.equal(await page.evaluate(`document.querySelector('[data-testid="graph-tooltip"]')`), null, 'H/d: the filter clears the hover');
    assert.equal(page.state.detailHits.length, 1, 'H/d: no extra read on either switch');
    assert.deepEqual(page.failures, [], 'H: no failed fulfilments');
    console.log('PASS H', JSON.stringify({ separation: Number(separation.toFixed(2)), kept: 'mem-node-35', hidden: 'mem-probe-5' }));
  } finally {
    await page.close();
  }
}

// I: free yaw (no clamp), the pick at yaw, and a screen-space shift-pan.
async function caseI(base) {
  const page = await openPage(`${base}/graph`);
  try {
    await override(page, 1600, 1000, 1);
    await load(page, base);
    await pinStage(page, 1292, 896);
    let rect = await stageRect(page);
    const x0 = rect.left + Math.round(rect.width / 2);
    const y0 = rect.top + Math.round(rect.height / 2);
    const before = await readStatus(page);
    await mouse(page, 'mousePressed', x0, y0);
    for (const step of [50, 100, 150, 200]) await mouse(page, 'mouseMoved', x0 + step, y0, { buttons: 1 });
    await mouse(page, 'mouseReleased', x0 + 200, y0);
    await settle(150);
    const first = await readStatus(page);
    assert.ok(Math.abs(first.yaw - 25) <= 0.01, `I/1: 200 px spins 25 deg, got ${first.yaw}`);
    assert.equal(first.tx, before.tx, 'I/1: a spin never pans tx');
    assert.equal(first.ty, before.ty, 'I/1: a spin never pans ty');

    // A fresh grab spins on from 25; nothing clamps it.
    await mouse(page, 'mousePressed', x0, y0);
    for (const step of [100, 200, 300, 400]) await mouse(page, 'mouseMoved', x0 + step, y0, { buttons: 1 });
    await mouse(page, 'mouseReleased', x0 + 400, y0);
    await settle(150);
    const second = await readStatus(page);
    assert.ok(Math.abs(second.yaw - 75) <= 0.01, `I/2: 400 more px reaches 75 deg, got ${second.yaw}`);

    // The pick at 75 deg lands on node 35's projected pixel.
    const cam = await readCamera(page);
    const target = await spherePixel(page, 35);
    assert.ok(target, 'I/3: node 35 stays on the front face at 75 deg');
    let nearest = Infinity;
    for (let i = 0; i < N; i += 1) {
      if (i === 35) continue;
      const other = projectPoint(cam, gridPoint(i));
      if (other) nearest = Math.min(nearest, Math.hypot(other.x - target.x, other.y - target.y));
    }
    assert.ok(nearest > 8, `I/3: the nearest neighbour must stay outside the pick radius, got ${nearest.toFixed(2)}`);
    await mouse(page, 'mousePressed', target.x, target.y);
    await mouse(page, 'mouseReleased', target.x, target.y);
    await settle(250);
    assert.deepEqual(page.state.detailHits, ['mem-node-35'], 'I/3: the pick at 75 deg lands on node 35');

    // R13: close before the pan, or the shift-drag lands on the drawer.
    await pressEsc(page);
    await waitClosed(page, 'I/3 drawer closed by Escape');
    assert.equal(await attr(page, 'data-drawer-open'), 'false', 'I/3: Escape closes the drawer before the pan');

    // I/4: a 200 px shift-drag is a screen-space pan, not the old plane delta.
    rect = await stageRect(page);
    await mouse(page, 'mousePressed', rect.left + 200, rect.top + 200, { modifiers: 8 });
    await mouse(page, 'mouseMoved', rect.left + 400, rect.top + 200, { buttons: 1, modifiers: 8 });
    await mouse(page, 'mouseReleased', rect.left + 400, rect.top + 200, { modifiers: 8 });
    await settle(150);
    const panned = await readStatus(page);
    assert.equal(panned.yaw, second.yaw, 'I/4: a shift-drag never spins');
    assert.ok(Math.abs(panned.tx - 200) <= 1, `I/4: tx ${panned.tx} != 200`);
    assert.ok(Math.abs(panned.ty) <= 1, `I/4: ty ${panned.ty} != 0`);

    assert.deepEqual(page.failures, [], 'I: no failed fulfilments');
    console.log('PASS I', JSON.stringify({ yaw: [first.yaw, second.yaw], tx: panned.tx, ty: panned.ty, node: 35, nearest: Number(nearest.toFixed(2)) }));
  } finally {
    await page.close();
  }
}

// P: the painted Canvas2D sphere. Always on `?gl=0`, so getImageData reads a 2D
// canvas on every machine. Geometry comes from the hooks and the mirrored
// projection; every number below is a pixel read, not a hook echo.
async function caseP(base) {
  const page = await openPage(`${base}/graph?gl=0`);
  try {
    await override(page, 1600, 1000, 1);
    page.state.probe = true;
    const fresh = async () => {
      await load(page, base, '?gl=0');
      await pinStage(page, 1292, 896);
    };
    await fresh();
    const colours = await themeColours(page);
    const fill = parseColour(colours.fill);
    const accent = parseColour(colours.accent);
    assert.ok(fill && accent, `P: the theme colours must parse, got ${JSON.stringify(colours)}`);

    // P1: yaw paints. Node 35 lights at yaw 0; after 160 px it sits at 20 deg,
    // its new pixel lit and the old one vacated.
    const front0 = await spherePixel(page, 35, probePoint);
    assert.ok(nearColour(await pixelAt(page, front0), fill), 'P1: node 35 lit at yaw 0');
    await mouse(page, 'mousePressed', front0.x, front0.y);
    await mouse(page, 'mouseMoved', front0.x + 160, front0.y, { buttons: 1 });
    await mouse(page, 'mouseReleased', front0.x + 160, front0.y);
    await settle(150);
    assert.ok(Math.abs((await readStatus(page)).yaw - 20) <= 0.01, 'P1: 160 px is 20 deg');
    const front1 = await spherePixel(page, 35, probePoint);
    const [newPx, oldPx] = [await pixelAt(page, front1), await pixelAt(page, front0)];
    assert.ok(nearColour(newPx, fill), `P1: node 35 lit at 20 deg, got ${JSON.stringify(newPx)}`);
    assert.ok(oldPx[3] < 40, `P1: the old pixel is vacated, alpha ${oldPx[3]}`);

    // P2: the front node paints at its projection; a far control pixel is dark.
    await fresh();
    const rect = await stageRect(page);
    let front = await spherePixel(page, 35, probePoint);
    assert.ok(nearColour(await pixelAt(page, front), fill), 'P2: the front node paints at its projection');
    const controlPx = await canvasPixel(page, rect.width - 20, 20);
    assert.ok(controlPx[3] < 10, `P2: the control pixel is dark, alpha ${controlPx[3]}`);

    // P3: the limb node paints where the projection puts it; its mirror is dark.
    let limb = await spherePixel(page, N + 2, probePoint);
    assert.ok(nearColour(await pixelAt(page, limb), fill), 'P3: the limb node paints at its projection');
    const mirrorX = 2 * (rect.left + rect.width / 2) - limb.x;
    const mirrorPx = await pixelAt(page, { x: mirrorX, y: limb.y });
    assert.ok(mirrorPx[3] < 10, `P3: its mirror pixel is dark, alpha ${mirrorPx[3]}`);

    // P4: the back face is culled before the 1/D band, node 35 still lit in the
    // same frame. The probe sits at z2 = 0.0200: culled by HORIZON_Z = 0.25 but
    // painted by the wrong code HORIZON_Z = 0. The dark pixel is the probe's own
    // raw projection, 96.79 px clear of every painted disc.
    const back = await spherePixel(page, N + 3, probePoint);
    assert.equal(back, null, 'P4: the z2 = 0.0200 probe is behind the horizon');
    const backPx = await pixelAt(page, projectRaw(await readCamera(page), probePoint(N + 3)));
    assert.ok(backPx[3] < 10, `P4: the back-face pixel is dark, alpha ${backPx[3]}`);
    assert.ok(nearColour(await pixelAt(page, front), fill), 'P4: node 35 is lit in the same frame');

    // P5: near paints over far. Select the far node; the sample 3.72 px from the
    // near centre (on the far ring, inside the near fill) stays the fill colour.
    const near = await spherePixel(page, N, probePoint);
    const far = await spherePixel(page, N + 1, probePoint);
    const gapPx = Math.hypot(far.x - near.x, far.y - near.y);
    const ringFar = far.r * 0.9 + 1.5;
    const t = 1 - ringFar / gapPx;
    const sample = { x: near.x + (far.x - near.x) * t, y: near.y + (far.y - near.y) * t };
    assert.ok(gapPx < near.r * 0.9 + ringFar, `P5: the pair must overlap, gap ${gapPx.toFixed(2)}`);
    assert.ok(Math.hypot(sample.x - near.x, sample.y - near.y) < near.r * 0.9, 'P5: the sample is inside the near fill');
    await mouse(page, 'mousePressed', far.x, far.y);
    await mouse(page, 'mouseReleased', far.x, far.y);
    await settle(250);
    const selectedPx = await pixelAt(page, sample);
    assert.ok(nearColour(selectedPx, fill), `P5: the near fill covers the far ring, got ${JSON.stringify(selectedPx)}`);
    assert.ok(!nearColour(selectedPx, accent, 30), 'P5: the sample is not the accent ring');

    // P6: the filter gates the paint, and the scene is built once from the whole
    // payload so the globe does not move. Its own 90-node fixture: the 60-grid
    // (project 0) plus 30 project-1 extras at (1100, 1380). The extras move the
    // median (1500 -> 1320) and rmax (349.9 -> 456.9), so a per-filter rebuild
    // would shift node 35 by 329.3 px and this pixel would go dark.
    page.state.probe = false;
    page.state.filter = true;
    await fresh();
    const kept = await spherePixel(page, 35, filterPoint);
    const extra = await spherePixel(page, 60, filterPoint);
    const visibleAll = (await readStatus(page)).visible;
    assert.equal(visibleAll, 90, 'P6: the filter fixture is 90 nodes');
    await selectFilter(page, '0');
    const keptPx = await pixelAt(page, kept);
    assert.ok(nearColour(keptPx, fill), `P6: node 35 keeps its correct-map pixel, got ${JSON.stringify(keptPx)}`);
    const extraPx = await pixelAt(page, extra);
    assert.ok(extraPx[3] < 10, `P6: the filtered-out extra is not painted, alpha ${extraPx[3]}`);
    const visibleKept = (await readStatus(page)).visible;
    assert.equal(visibleKept, 60, `P6: the visible count falls to the grid, got ${visibleKept}`);
    page.state.filter = false;
    page.state.probe = true;
    await fresh();
    front = await spherePixel(page, 35, probePoint);
    limb = await spherePixel(page, N + 2, probePoint);

    // P7: perspective grows the disc toward the camera. At 7 px from the centre
    // node 35 is inside its 7.20 px fill and the limb node is outside its
    // 5.85 px fill; the near sample is antialiased, so grade coverage, not the
    // solid-fill threshold the centres use.
    const near7 = await canvasPixel(page, front.x - rect.left + 7, front.y - rect.top);
    assert.ok(near7[3] > 20, `P7: 7 px from node 35 is inside its fill, alpha ${near7[3]}`);
    const limb7 = await canvasPixel(page, limb.x - rect.left + 7, limb.y - rect.top);
    assert.ok(limb7[3] < 10, `P7: 7 px from the limb node is dark, alpha ${limb7[3]}`);
    assert.ok(nearColour(await pixelAt(page, limb), fill), 'P7: the limb centre is lit');

    // P8: dpr is carried into the draw.
    await override(page, 1600, 1000, 2);
    await fresh();
    const status8 = await readStatus(page);
    assert.equal(status8.dpr, 2, 'P8: dpr 2 is published');
    const backing = await page.evaluate(`(() => {
      const c = document.querySelector('[data-testid="graph-canvas"]');
      return { w: c.width, h: c.height };
    })()`);
    assert.equal(backing.w, Math.round(status8.stageW * 2), `P8: canvas.width ${backing.w} != stage_w * 2`);
    assert.equal(backing.h, Math.round(status8.stageH * 2), `P8: canvas.height ${backing.h} != stage_h * 2`);
    const rect8 = await stageRect(page);
    const front8 = await spherePixel(page, 35, probePoint);
    const dprPx = await canvasPixel(page, front8.x - rect8.left, front8.y - rect8.top);
    assert.ok(nearColour(dprPx, fill), `P8: node 35 lit at 2x its CSS pixel, got ${JSON.stringify(dprPx)}`);

    assert.deepEqual(page.failures, [], 'P: no failed fulfilments');
    console.log('PASS P', JSON.stringify({
      P1: { yaw: 20, oldAlpha: oldPx[3] },
      P2: { front: [front.x, front.y] },
      P3: { limb: [limb.x, limb.y] },
      P4: { back: null },
      P5: { gap: Number(gapPx.toFixed(2)), sample: [Number(sample.x.toFixed(1)), Number(sample.y.toFixed(1))] },
      P6: { visible: [visibleAll, visibleKept] },
      P7: { fill: [Number((front.r * 0.9).toFixed(2)), Number((limb.r * 0.9).toFixed(2))] },
      P8: { backing },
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
  ['P', caseP],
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

# 0035 — The graph sphere maps the layout with a Lambert azimuthal equal-area projection

- **Status:** Accepted (owner ruling, 2026-12-05)
- **Superseded in part by:** [0036](0036-flat-graph-layout.md) — flat layout, no sphere, no WebGL (2026-12-05).
- **Date:** 2026-12-05
- **Builds on:** the sphere renderer (commit `02b276c`, `web-ui/src/graph_scene.rs`), whose module doc
  pinned the map, the camera and the cull as hand constants; and the A/B wave report
  `.tmp/progress/graph-projection-ab.md`.
- **Decides:** the forward map in `web-ui/src/graph_scene.rs`, the CDP mirror in
  `web-ui/scripts/test-graph-cdp.cjs`, and the deletion of the cylindrical seam machinery.
- **Evidence:** the A/B measurement on the live 6,572-node `/api/graph` payload (artifact
  `.tmp/progress/graph-projection-ab.md`; **`.tmp` is gitignored, so this ADR is the durable record**)
  and the implementation's re-derived constants (wasm tests + CDP case P).
- **Wave:** graph projection r3 — one commit, no flag.

## Context

The shipped sphere mapped each memory with a Lambert **cylindrical** equal-area map: `x` to longitude via
a payload min/max normalisation with the seam rotated into the widest empty meridian band, `y` to
`sin(latitude)` from the Y extent.

Measured on the live 6,572-node layout, the bounding box is square (aspect 1.001) but the dense region is
a **2.01:1 horizontal band** — 71.1 % of nodes sit within `0.2·Rmax` of the centre, and the top-decile
bbox is 148×74 at −2.1°. A cylindrical map pins that whole band to one latitude and wraps it into a bright
equatorial ribbon; no camera angle fixes it. The owner's acceptance test was an Obsidian-style dense core
facing the camera at rest, with the drag spin preserved.

## Decision

Map the layout once onto the unit sphere with a **Lambert azimuthal equal-area** projection about the
layout's **coordinate median** (not the mean, not a density peak), `r = hypot(dx, dy) / rmax`, `θ = 2·asin r`,
`az = atan2(dy, dx)`, point `(sin θ·cos az, sin θ·sin az, cos θ)`, then **pre-rotate by `−PITCH`**
(`0.261_799_4` rad) so the pole — the median node — lands at the stage centre at rest.

Verdict: **B wins** over A (azimuthal equidistant about the same coordinate median).

| measurement (6,572 nodes, same camera/stage/centre) | shipped cylinder | A: equidistant | B: LAEA |
|---|---|---|---|
| dense-core offset from stage centre (px) | 207.8 | 30.4 | **19.4** |
| visible fraction of the payload | 84.7 % | 86.8 % | **94.5 %** |
| alpha-weighted rim/core density ratio | — | 4.0 % | **1.8 %** |
| silhouette circularity | 36/36 sectors | 36/36 | 36/36 |
| pick round-trip worst drift (9,968 point-yaw pairs) | — | 1.17e-11 | 1.17e-11 |

**Median, not the density peak.** The density peak (25.4 units from the dense core) buys ≈5 px of
dense-core offset accuracy and adds a hidden histogram-resolution parameter; the mean is dragged 179.9 units
off the core by the sparse halo. The median lands inside the dense core's bbox (19.4 px residual), is
deterministic, and has no tuning parameter. Do not "improve" it with a density estimator.

The scene is built **once** from the whole payload (`graph.rs:430`), never per filter, so the globe cannot
jump when the project filter changes.

## Consequences

- **The seam machinery deletes entirely.** An azimuthal map's branch cut is continuous, so `GAP_EPS`, the
  `us` sort/dedup, the largest-empty-column loop and its test go. One test is deleted and three added
  (median-at-centre, radius monotone, LAEA hand constants); one is renamed and its fixture enlarged.
- **Every derived constant moves.** Node 35 of the CDP grid becomes the exact pole: (646.00, 448.00) at
  rest, not (646.00, 478.27) — the whole probe row in CDP case P is re-derived from the mirrored map, never
  pasted.
- **The BIG fixture draws more.** 3,533 of 6,000 (58.9 %) front-facing versus 2,267 (37.8 %) under the
  cylinder (measured on the same `bigNodes()` fixture, ratio 1.56), so CDP case F's gross-regression
  tripwire moves 120 → 190 ms (the same 2.4× margin over the measured max). The real frame budget stays
  owner-checklist item 7.
- **The layout's 2.01:1 shape survives as an ellipse**, not a circle: azimuthal equal-area preserves the
  layout's own anisotropy. Accepted; a radial projection cannot invent isotropy.
- **The pick is untouched.** It searches `Frame` screen positions; `unproject` inverts the camera only, so
  the map's single-valuedness is not load-bearing for picking.
- WebGL2 remains a pass-through over the same `Frame`; this container has no WebGL2 context, so the owner
  checklist is its only proof. No WebGL assertion is added and the pass-through is not weakened.

## Rejected

- **A, azimuthal equidistant** (`θ = π·r`): acceptable but loses half the central concentration and
  doubles the rim brightness (30.4 px vs 19.4 px core offset; 4.0 % vs 1.8 % alpha-weighted rim/core).
- **Keeping the cylinder with the seam rotated elsewhere:** the defect is the projection class, not the
  seam position; moving the seam does not unwrap the band.
- **GPU vertex transform with a CPU mirror for picking:** the tested mirror would not be the code that
  draws, so the geometry becomes unassertable in a container without WebGL.

# 0036 — The graph drops the sphere for a flat centre-dense disc

- **Status:** Accepted (owner ruling, 2026-12-05)
- **Amended by:** [0037](0037-graph-hierarchy.md) - the flat disc becomes the memory tier of a profile-rooted map (2026-12-05).
- **Supersedes in part:** [0035](0035-graph-sphere-projection.md) — the sphere map, its perspective and
  its cull are deleted; the ADR body stays as the record of that layout.
- **Date:** 2026-12-05
- **Builds on:** the A/B wave report `.tmp/progress/graph-flat-ab.md` and its prototype
  `.tmp/scratch/proto-flat/` (`measure.cjs`, `r3.cjs`, `r5.cjs`, `timing.cjs`), all gitignored, so this
  ADR is the durable record.
- **Decides:** the map in `web-ui/src/graph_scene.rs`, the mirrored map in
  `web-ui/scripts/test-graph-cdp.cjs`, the pan/zoom interaction in `web-ui/src/graph.rs`, and the
  deletion of the WebGL arm.
- **Evidence:** MEASURED on the live 6,572-node `/api/graph` payload at 1292x896 (centre 646,448,
  `MOUNT = 0.42·min = 376.32`), re-derived by the wasm tests and CDP case P after implementation.
- **Wave:** graph flat r4 — three commits (WebGL deletion, the flat disc, this record).

## Context

0035 mapped each memory with a Lambert azimuthal equal-area projection onto a sphere, then put a
pinhole perspective, a back-face cull and a depth sort in front of it. The owner rejected that layout:
a rotating sphere hides most of the payload, the azimuthal map cannot be read as a layout, and the
cull plus perspective make two nodes' screen positions depend on a camera angle nobody can predict.

The brief asked for a flat, centre-dense layout: the payload's dense core at the stage centre, readable
by nearest-neighbour spacing, and a pick that is single-valued.

## The two arms, measured

Both arms were measured with the same scripts at equal maximum screen radius. Columns are: core offset
from the stage centre (px), nearest-neighbour spacing p50 (px), nodes sharing a 0.5 px pixel (%), nodes
within 8 px of another node (%).

| arm | core off | nn p50 | 0.5 px dup | colliding <= 8 px |
| --- | --- | --- | --- | --- |
| the sphere at rest (94.5 % visible) | 18.8 | 2.02 | 1.1 % | 89.4 % |
| **identity `rho = r` + 8 angle bands** (adopted) | **5.87** | **0.94** | **5.89 %** | **85.8 %** |
| a length-warp law (`rho = r^gamma`) + 8 bands | 10.42 | 1.59 | 1.55 % | 79.6 % |

**Neither arm as briefed wins.** The brief's "gravitate to the centre" is only reachable by
`gamma > 1`, which crushes the core to sub-pixel spacing (8-56 % duplicate pixels) and destroys the
pick; `gamma < 0.7` does the opposite and spreads the core outward, worse than the sphere's 18.8 px.
Every monotone `rho(r)` is therefore either a spread or a crush, and the sphere's apparent centring was
the pinhole magnification, not the map.

The adopted map is the two-operation one that reads honestly: `rho = hypot(dx,dy)/rmax` about the
payload's coordinate median (no law invented), then a stratified pass that rank-normalises angles per
equal-count radial band. It centres the core best of the three (5.87 px, 3.2x better than the sphere)
and its 5.89 % overplot is named and mitigated by the pick rule, not hidden.

## The stratified pass

Sort nodes by `(r, index)`, cut into 8 equal-count bands, and inside each band of at least 144 nodes
sort by `(atan2, r, index)` and assign `angle = -PI + TAU*(k + 0.5)/m` to the node at rank `k`.
`BAND_MIN = 144` is arithmetic: a band smaller than 144 cannot fill 144 sectors, so it is skipped and
its angles stay the true `atan2`. The pass is a pure function of the sorted payload — no hash iteration, no seed — so the
map is deterministic and identical between the Rust side and the CDP mirror.

Measured on the live payload (`.tmp/graph.json`, 6,572 nodes), re-derived with
`node .tmp/scratch/bands-verify.cjs` (a term-for-term mirror of `FlatMap::new`): the eight equal-count
bands hold 822/821/822/821/822/821/822/821 nodes, every one at or above `BAND_MIN = 144`, and the pass
runs in all eight. Its assignment is `angle = -PI + TAU*(k + 0.5)/m` per band, a `360/m` step: 0.4380 deg
in a 822-node band and 0.4385 deg in an 821-node one. On the 144-sector (2.5 deg) measurement grid every
band ends with 0 empty sectors (band 7 has 22 empty before the pass), and the widest assigned step is
0.4385 deg.

On the 1,200-node `grid_map(30,40,1.0)` fixture — 150 nodes per band, `360/m = 2.4000 deg` — the widest
gap between neighbouring assigned angles over the painted nodes is 4.80 deg in band 0 and 2.40 deg in
bands 1-7, and the 144-sector grid leaves 1 empty sector in band 0 and 0 in the other seven. Band 0's 150
nodes include the fixture's single `rho = 0` node, which paints at the centre; bands 1-7 paint all 150.

The thin-slice arithmetic is `144 - min(m, 144)`: the fewest empty sectors an injective assignment of `m`
nodes into 144 sectors can leave. The gate's three slices, empty 2.5 deg sectors pre-pass -> post-pass:
129 -> 130 for 15 nodes (`r 0.605313-0.611877`), 134 -> 134 for 10 (`0.598369-0.604182`), 82 -> 61 for
109 (`0.550024-0.598432`); all three lie inside band 7, and the residual empties are collisions — one
sector can hold several nodes. The pass has no CDP coverage of its own (the fixtures are below
`BAND_MIN`); the 1200-node wasm test is its only gate.

## Consequences

- The layout reads as a disc with a dense centre and a lopsided rim; the emptiness is the payload's.
  Node-level screen deciles out of 6,572: 3447, 1224, 548, 405, 331, 233, 213, 114, 44, 13.
- 5.89 % of nodes share a pixel with another (387 nodes); the pick rule is the only mitigation: one
  scan, `<=` the 8 px radius, strict `<` on distance so a tie keeps the later entry — the mark painted
  on top. No jitter, no repulsion, no random seed.
- Pan and zoom are a pure screen-space affine, `screen = scale·b + (tx, ty)`, with the wheel anchored
  by `t' = t + (at - t)·(1 - ratio)`. Nothing about the layout depends on them.
- **0035's "2.01:1 dense core" is corrected**: that figure came from a decile of *cells* on an 80x80
  grid, not from nodes. On nodes the dense core is round (bbox aspect 1.003, elongation 1.23, axis
  33.6 deg) and its centroid sits (+35, +32) from the coordinate median. Do not reuse 2.01.
- **The WebGL arm is deleted** (one commit): the CPU draw is 0.5-0.6 ms build and 2.3-2.8 ms draw p95
  at 12 MP (MEASURED, `timing.cjs`), so the GPU path bought nothing this payload can show. The risk is
  named: on a machine where the software raster is the bottleneck, the fallback is evidence-backed only
  here. `git revert` of that one commit restores it.
- The 20/25 ms rAF target cannot be certified in this container for either arm — the frame gap is
  compositor-bound — so the CDP F tripwire stays a gross-regression guard (`max <= 190`), never a
  budget claim.

## Verification

- wasm: 323 -> 318 (27 -> 22 in `tests/graph_scene.rs`: 10 deleted, 6 renamed, 5 added, 11 kept).
- CDP: `PASS A B C D E F G H I P` in one run; case P is P1, P2, P3, P5, P6, P7, P8 (P4 deleted with
  the cull it tested).
- The scoped token grep over the seven edited files prints nothing; the class census is unchanged
  (`sites=254 literal=227 const=22 brace=5 residue=0`, `emitted=205 hooks=205`), because the gate
  counts `class=` tokens, not `data-*` hooks.

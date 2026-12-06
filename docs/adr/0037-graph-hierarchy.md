# 0037 — The flat disc becomes the memory tier of a profile-rooted map

- **Status:** Accepted (owner ruling, 2026-12-05)
- **Amends:** [0036](0036-flat-graph-layout.md) — the flat disc keeps its projection, its pick rule and
  its pan/zoom, but it is no longer the whole map: it becomes the memory tier inside a profile-rooted
  hierarchy. 0036's body stays as the record of the flat-disc decision.
- **Date:** 2026-12-05
- **Builds on:** the A/B wave report `.tmp/progress/graph-hierarchy-ab.md`, the prototype
  `.tmp/scratch/hier4.cjs` (both arms, the cap-held baseline and the A/B rows), the no-cap probe
  `.tmp/scratch/gate-nocap.cjs` (reproduces 490,600 / 1,217), `.tmp/scratch/gate-fixtures.cjs`,
  `.tmp/scratch/hier5.json`, `.tmp/scratch/paint-bench.js`, `.tmp/scratch/shape-check.json` and
  `.tmp/scratch/e27-r3.mjs` (the E27 literals and their measured sample clearances), all gitignored —
  so this ADR is the durable record.
- **Decides:** the layout in `web-ui/src/graph_scene.rs`, the mirrored map in
  `web-ui/scripts/test-graph-cdp.cjs`, and the profile read, pick dispatch, drag coalescer and drag dpr
  in `web-ui/src/graph.rs`.
- **Evidence:** MEASURED on the live 6,572-node `/api/graph` payload at 1292x896 (centre 646,448,
  `MOUNT = 0.42·min = 376.32`), re-derived by the wasm tests and CDP cases P and Q after implementation.

## Context

0036's disc is centre-dense but structureless: a payload with 28 projects reads as one cloud, and the
owner's question — where does this memory sit relative to its project, and its project relative to me —
has no answer on it. At 6,572 nodes the flat disc as shipped (no cap) puts 490,600 node pairs inside
8 px and 1,217 nodes in the worst 8 px disc; with the 2.5 px cap that becomes 133,379 pairs and 188
nodes. The owner asked for profile -> project -> memory and for the all-project relations to stay
visible; a hierarchy that hides the cross-project edges would trade one unreadable map for another.

## The two arms, measured

Both arms were measured on the same payload with the same scripts. Columns: overlapping node pairs,
nodes in the worst 8 px disc, and the intra / cross chord lengths (mean / p95, px). The cap-held
baseline (2.5 px marks) is the fair comparison for either arm; the no-cap shipped row is the status quo.

| arm | overlapping pairs | worst disc | intra mean / p95 | cross mean / p95 |
| --- | --- | --- | --- | --- |
| shipped, no cap | 490,600 | 1,217 | 18.8 / 52.3 | 21.0 / 55.1 |
| shipped, cap 2.5 | 133,379 | 188 | — | — |
| A: project ring, radial rank inside the sector | 6,081 | 4 | 150.9 / 353.4 | 269.9 / 450.1 |
| **B: profile centre, project sectors, area-uniform rank** (adopted) | **2,552** | **5** | **87.8 / 239.6** | **288.6 / 495.2** |

B beats A on overlaps (2,552 vs 6,081) and on intra legibility (87.8 px vs 150.9 px mean) while paying
a longer cross chord (288.6 px vs 269.9 px) — the accepted cost, because a cross-project relation is
rare (7.57 %) and the long chord is what makes it visible as cross-project. Arm B dominates the rest of
the gamma family on the same metric: C (raw radius) 29,937 / 52 / 36.3 px, D 14,438, E 9,118, F 6,780.

Against the cap-held baseline B gains **52.3x** fewer overlapping pairs and **37.6x** fewer nodes in
the worst disc; the cap alone buys 3.68x / 6.47x, and the total change from the uncapped disc is
192x / 243x.

## Decision

- **Profile root.** One client read of the existing `/api/user-profile` (`get_user_profile_spec`), never
  a field on `/api/graph`. The root is drawn at the stage centre at `PROFILE_R = 9` px and labelled with
  `label_for(exists, displayName, userName)`: the display name, else the user name, else `"You"`. A
  failed read, `exists: false` and a blank name all keep `"You"`; the label never blocks the graph.
- **Project roots** sit on a ring of `R_P = 0.16` at `-PI + TAU*(p + 0.5)/P`, radius
  `PROJECT_R * scale.min(1.0)` (5.5 px at rest). Both root radii stop growing above scale 1 so they
  cannot swallow the memory tier when zoomed in; unscaled radii overlap project marks below
  `scale ~0.82`.
- **Memories** are ranked inside their project by raw distance from the payload's coordinate median,
  placed in that project's count-fair sector `[R_IN, R_OUT] = [0.24, 1.0]` at the area-uniform radius
  `r = sqrt(R_IN^2 + t*(R_OUT^2 - R_IN^2))`, `t = (rank + 0.5)/m`, then spread by an 8-band angular pass
  **per sector**. Count-fair widths are floored at `MIN_WEDGE = 0.06855 rad` (3.93 deg — the angular
  size of an 8 px pick disc at the reference mount) and rescaled to `TAU`, so a one-node project still
  gets a visible wedge and 28 projects still tile the circle.
- **Marks are capped**, `r = base.min(CAP * scale)` with `CAP = 2.5` px and `base = 2 + sqrt(degree)`.
  At rest every mark is 2.0-2.5 px, so the hierarchy reads as structure rather than as a degree
  histogram; zooming releases the cap.
- **Three edge classes plus focus.** The kNN layer splits into intra-project (`0.06`) and
  cross-project (`0.04`) chords — 16,228 intra / 1,330 cross pairs, 7.57 % — the layer toggle still
  switches it on and off. The selected node's incident pairs are drawn **only** at `0.25`, moved out of
  the main buffers so the alpha is exact and nothing composites (the 0.06-over-0.25 composite gave
  0.295 and was rejected). Root-to-memory segments draw at `0.10`: `28 + 6,572 = 6,600` on the live
  payload.
- **Drag coalescing.** Pointer moves write an absolute target into a `PaintGate`; one `requestAnimationFrame`
  takes the latest value and writes `transform` only when it is `Some`. Eight moves in one frame paint at
  most three frames and land at the last target, never the accumulated sum.
- **Drag dpr.** The canvas paints at dpr 1 while `panning`, and every terminal pointer path
  (`pointerup`, `pointercancel`, `pointerleave`) applies the pending target **before** restoring dpr, so
  the final move is painted at its final position and a lost pointerup cannot strand the canvas.
- **Pick dispatch.** `hit_test` tries memories first (8 px, tie to the later entry), then roots at their
  scaled mark radius. Hover uses only `Hit::Node`; a memory click selects, a profile click clears the
  filter and the selection, a project click filters to that project and clears the selection.

## Consequences

- The map reads as a hierarchy: the profile at the centre, one wedge per project on the ring, each
  wedge's memories on a count-fair angular fan with an empty annulus hole inside `R_IN`. The disc's
  emptiness is now the payload's, as before.
- `BAND_MIN`, `rmax` and the whole-map band pass are retired; the shipped 6,572-node payload needs no
  threshold. A project with `m <= 8` collapses to a single ray (every band holds one node, at the sector
  mid-angle); `m >= 9` fills all eight bands with `floor(m/8)`..`ceil(m/8)` nodes — 2,1,1,1,1,1,1,1 at
  `m = 9`, 3x8 at `m = 24`, 6,5,5,5,5,5,5,5 at `m = 41`, 9,8,8,8,9,8,8,8 at `m = 66`. The 28 live
  projects fall in three buckets: 8 at `m <= 8`, 11 between 9 and 66, 9 at `m >= 81`.
- Project sectors are not uniform: the largest is 172.2 deg, the smallest 3.4 deg. A uniform 28-way
  split would put neighbouring roots `2 * R_P * sin(PI/28) * MOUNT = 13.48 px * scale` apart; the
  count-fair ring spaces them unevenly around that.
- Paint cost is unchanged in kind: 2.4 ms p50 / 3.1 ms p95 (nodes 1.3, edges 1.3, hierarchy
  +0.4 / +1.2) — a few percent of a frame; a cold raster is 169.1 ms. The
  frame p95 is 81.2 ms at dpr 2 and 67.4 ms at dpr 1, MEASURED by the harness timer in the Step-9
  full-suite run of `test-graph-cdp.cjs` on this commit; the pre-implementation A/B read 83.9 / 33.4
  and is not the shipped figure. In this container (headless software Canvas2D) the lag is
  compositor-bound. On the owner's machine that stays **INFERRED**. The two levers (rAF coalescing,
  drag dpr 1) stand either way; no raster cache is added.
- **Determinism and filter invariance.** Every sort is `(key.total_cmp, ..., index)` and the map is
  built once from the full payload, so a filter change repaints without moving anything. Non-finite
  coordinates fall back to radius 0, a project index is clamped below `P`, and an empty band or an empty
  payload divides by nothing.
- **One-project payloads** get the whole circle (`TAU`); no division by zero. A missing or failed
  profile keeps `"You"` and changes nothing else.

## Verification

- wasm: 318 -> 325. In `tests/graph_scene.rs` 22 -> 29: 18 fns keep their name; 3 are deleted
  (`…puts_the_median_node_at_the_stage_centre`, `…small_bands_keep_true_angles`,
  `…band_pass_preserves_radius`); `…points_lie_within_the_unit_disc` is renamed to
  `…points_lie_in_their_sector_and_the_annulus`; 10 are new (22 - 3 + 10 = 29, the rename carried in
  place by name comparison).
- CDP: `PASS A B C D E F G H I P Q` in one run; case P is P1, P2, P3, P5, P6, P7, P8 and case Q is
  Q1-Q5 (profile label and centre, project roots on the ring, a memory in its own sector, the three edge
  alphas with their clearances, the rAF coalescer). Case F additionally proves the drag dpr and the
  `pointercancel` / `pointerleave` flush.
- The scoped token grep over `web-ui/src/graph_scene.rs`, `web-ui/src/graph.rs`,
  `web-ui/tests/graph_scene.rs` and `web-ui/scripts/test-graph-cdp.cjs` prints nothing for
  `BAND_MIN|rmax`; the class census is unchanged (`sites=254 literal=227 const=22 brace=5 residue=0`,
  `emitted=205 hooks=205`), because the gate counts `class=` tokens and the inline root label carries
  none.

## Amendment - interaction policy (2026-12-06, base a322914)

The owner reported the live graph as "laggy and only show 1 profile and can't click to show
memories"; `.tmp/progress/graph-hierarchy.live-debug.md` measured all three on the running engine
(REPORTED: 6,678 nodes, 27 projects; one hover repaint 690 ms at dpr 2 vs 70 ms at dpr 1; 29 paints
for 40 hover moves; a 4 or 6 px press pans and selects nothing while a 0-3 px press selects and
pans by the drift; 30 synchronous moves already coalesce to 1 paint).

- **Click vs drag.** A press is a drag only once travel exceeds `DRAG_THRESHOLD = 6.0` CSS px,
  strictly. 6 < `PICK_RADIUS = 8`, so a press classified as a click still releases inside the pick
  disc of the point it started on; 3 px was measured to misclassify real clicks. No pan target is
  offered and no `panning` is armed until `moved` flips, so a plain click pans nothing and never
  resizes the backing store (it used to pay a dpr 2 -> 1 -> 2 pair). A drag that crosses the
  threshold on its first move pans from that move.
- **dpr transition cost.** The one-time backing-store resize (dpr 2 -> 1 on drag start, 1 -> 2 on
  release) moved from `pointerdown` - paid on every click - to the first drag move, paid once per
  drag; a click no longer resizes the backing store. The resize is inherent to the dpr drop and is
  now measured inside the drag window (the CDP F harness logs it as `transitionMs`), not newly
  created; no paint occurs at dpr 2 during the drag (proven by the F proof gate).
- **Hover coalescing.** Hover goes through the same `PaintGate` (`HoverState { node, root }`); the
  rAF callback is the only writer of `hover`/`hovered_root`, so a sweep paints at most once per
  frame. It removes the redundant repaints (29 paints for 40 moves -> at most 1 per frame); it does
  not lower a single hover frame's raster cost. This supersedes "Hover (non-drag) stays synchronous".
- **Interaction suppression is `panning`-only.** While `panning`, and only then, the frame drops
  `edges` and `cross_edges` and keeps `hier_edges`, `focus_edges`, marks and roots. A hover of any
  kind - node or root - keeps every layer: `hit_test` picks within the 8 px `PICK_RADIUS` whatever
  the mark size, and the pick discs cover 3.2x the annulus (1,342,000 px^2 vs 419,200 px^2), so a
  hover-triggered suppression would skeleton the graph under an ordinary pointer and rob a hovered
  node of its own kNN/cross relations. Hover keeps the device dpr: dropping to dpr 1 resizes the
  backing store on every mark crossing and blurs the graph to read one tooltip. The lever is
  measured, not guessed: the memory-edge strokes dominate a repaint (17,756 -> 20,671 strokes moved
  one 716 -> 1,642 ms). If hover still lags on the owner's INFERRED-GPU machine, the next measured
  lever is dpr 1 while hovering or the batched single-path mark fill - a separate measured decision,
  not this one. This supersedes "Hover uses only `Hit::Node`" and "No labels on project roots".
- **Root identity.** `hovered_root` names the project under the cursor
  (`projects[r - 1].label`; the profile root keeps its profile label) in the existing tooltip.
- **Not changed.** Drag dpr 1, the terminal-path flush, the 8 px pick radius, `root - 1` filtering,
  no raster cache, no edge decimation. Rejected: hover-triggered suppression (skeleton, above); ring
  labels for all 27 projects (DOM clutter, census churn). Deferred, not rejected: dpr 1 while
  hovering and the batched single-path mark fill (the named next levers).
- **Verification.** wasm 325 -> 330, `tests/graph_scene.rs` 29 -> 34 (5 new, none deleted);
  CDP `PASS A B C D E F G H I P Q R`; the class census pair unchanged.

## Amendment - zoom buttons and a hover rest (2026-12-06, base 032dc1e)

`.tmp/progress/graph-lag-round2.md` re-measured the interaction build (HEAD `032dc1e`, live
6,519-6,522 nodes / 17,192-17,210 kNN pairs at dpr 2): a hover repaint cost ~694 ms, and the whole
cost was Canvas2D rasterisation, not paint JS or `Frame::build`. The root cause was the edge stroke:
`draw_canvas2d` set `line_width = 1.0` under the `(dpr,0,0,dpr,0,0)` transform, i.e. 2 device px at
dpr 2, and a 2-px anti-aliased segment is ~12x a 1-px hairline (17,210 segments 355.4 ms vs 30.3 ms;
full frame 871.4 vs 82.7 ms). This amendment supersedes "the wheel is a zoom input" and "a hover
paints immediately".

- **Hairline edges.** `edge_line_width(dpr) = 1.0/dpr` (guarded: a non-positive ratio returns 1.0),
  used by the four edge strokes only. Edges are now one device pixel at any ratio; dpr 1 is unchanged.
  The accent ring keeps `1.5` CSS px (0-2 rings, the intended visible weight). Measured: CDP case S
  (6,000 nodes, dpr 2) hover repaint 737.6 -> 114.6 ms; the CDP ceiling is a 200 ms gross-regression
  tripwire, not a target.
- **Zoom buttons, no wheel.** `on:wheel` is gone, so the page scrolls and no handler calls
  `prevent_default`; `wheel_factor` is deleted. Two `type="button"` siblings of the layer toggle
  (`data-testid="graph-zoom-in"` / `graph-zoom-out`, `aria-label`led, no `class=`) call
  `zoom_button(view, ZOOM_STEP)` / `zoom_button(view, 1.0 / ZOOM_STEP)`, which is `zoom_about` at the
  stage centre. A press is independent of the pointer; zooming about a point now needs a pan
  afterwards. `zoom_about` is untouched, so a future ctrl+wheel-at-cursor is one handler.
- **Hover rest.** A non-drag move arms an 80 ms rest (`HOVER_REST_MS`) through `defer`, carrying a
  `StoredValue<u32>` token that every move bumps; a stale timer no-ops, and the newest offer goes
  through `PaintGate::offer_hover`, so `PaintGate` stays the only paint scheduler. A press, a pointer
  cancel, a pointer exit and a project-filter change each invalidate the pending rest. The committed
  hover lags 80 ms; a settled hover still paints exactly once (R2) and the drawer still opens on
  release (R1, R2b). Every rest read/write is `try_get_value`/`try_update_value`, because the timer can
  outlive the component and a disposed `StoredValue` aborts on `get_value`. Shortened to 80 ms on
  2026-12-06 at the owner's request; the CDP reads moved with it (R2 silent 50 ms, settled ~112 ms,
  R2b/R2c settle 30 ms).
- **Verification.** wasm 330 -> 332 (`tests/graph_scene.rs` 34 -> 36: `edge_line_width` at five ratios,
  `zoom_button` anchor + clamp); `tests/graph.rs` stays 9 (the two `wheel_factor` assertions are gone
  with the function, both clamp loops stay). CDP cases touched: A (button + inert wheel), G (G1-G4
  centre law, symmetry, wheel inert), I/4 (centre law after a pan), P7 (five 1.25x clicks = 3.0518x),
  R2/R2b/R2c (the rest, press cancel, hover-to-empty), R5 (300 ms settle). New case S. Full battery
  `PASS A B C D E F G H I P Q R S`; the class census pair is unchanged (`sites=254 literal=227
  const=22 brace=5 residue=0`, `emitted=205 hooks=205`).
- **Not changed.** `zoom_about`, the drag dpr, the pick radius, the filter `root - 1` mapping, no
  raster cache. Rejected: `1.5/dpr` on the accent ring (cosmetic); tracking `clear_timeout` (a stale
  closure is cheaper and cannot write); disabling the buttons at the clamp (the clamp is a no-op).
  Deferred: the base-raster cache - its earlier "169 ms" was the one-time base BUILD, not a per-frame
  blit (5-17 ms), so it is a viable measured follow-up, not a rejection.

## Amendment - a hover blit cache (2026-12-06, base 0e9da78)

- **What.** The static layer is drawn once into one detached, stage-sized canvas and blitted onto the
  visible canvas on every later paint; only the hover ring is stroked live, as an overlay, on both the
  blit and the direct path. Hover-only: pan keeps today's path byte-identical (the cache is bypassed
  while `panning`), and there is no pan margin.
- **The key.** Fourteen `CacheKey` fields (fourteen invalidation groups, with a map load counted as
  `map_version` + `map_nodes`): `map_version`, `map_nodes`, `w`, `h`, `dpr`, `scale`, `tx`, `ty`,
  `filter`, `layer`, `selected`, `pinned`, `fill`, `accent`. `pinned` guards ahead of its writer
  (`graph.rs:302`, no `pinned.set` today). `w`/`h`/`dpr` are kept in the key although the `sized`
  guard (`graph.rs:646-647`) is their real trigger: they also change the pixels, and a key omitting
  them would mis-describe the cache.
- **The guard order.** `interacting` -> `sized` -> `needs_rebuild` -> blit. `sized` is evaluated
  before `needs_rebuild` so a dpr-1 visible canvas can never be blitted by a dpr-2 key; a
  returned-to-origin drag (V11) restores the key bit-exactly, so only `sized` can force that rebuild.
- **The map proxy.** `(version, nodes.len())` identifies the map, safe only because `map` and `scene`
  are set together (`graph.rs:455-456`) and the payload is fetched once per mount. Do not add a hash.
- **Theme.** `theme_colours()` is read on every paint in its old position (`graph.rs:627`), and
  `fill`/`accent` are key fields, so a runtime toggle (`shell.rs`) makes the next paint miss and
  rebuild exactly once (~92 ms, then 16.9 ms per hover) instead of blitting the old palette.
- **Memory.** One extra RGBA backing store, `2584x1792` = 18,522,112 B = 17.66 MiB at the pinned
  1292x896 stage/dpr 2 (4.42 MiB at dpr 1): canvas memory doubles, not triples. The rejected
  `MAX_RASTER_PX` cap does not exist in this tree; the large-stage knob, if ever needed, is one line.
- **The margin raster stays rejected.** Pan optimisation is out of scope; the measured follow-up
  remains the base-raster cache's build cost, not a per-frame blit.
- **Verification.** wasm 332 -> 337 (`tests/graph.rs` 9 -> 12: first build, identical key, fourteen
  rows; `tests/graph_scene.rs` 36 -> 38: `hover_ring` centre/radius and absence). Four clippy gates
  clean, both `cargo fmt --all --check` clean. CDP: A-T unamended and passing; new `U` (hover budget)
  92 -> 16.9 ms, `V` (the invalidation matrix, one killable mutant per row), `W` (cached blit equal to
  a stubbed direct-draw reference, ring confined to its annulus), `X` (theme toggle rebuilds once).
  Class census pair unchanged (`sites=254 literal=227 const=22 brace=5 residue=0`,
  `emitted=205 hooks=205`). `grep -rn "fn draw_canvas2d" web-ui/src` = 1,
  `grep -c "draw_canvas2d(" web-ui/src/graph.rs` = 2.

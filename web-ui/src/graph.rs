//! The Memory Explorer Graph screen.
//!
//! One force-directed map of the whole memory store: the server lays out every
//! memory once and the browser blits a bounded base bitmap under a pan/zoom
//! transform. A kNN edge layer is the default, a chain-capped shared-tag layer
//! is the toggle, the project filter changes visibility only, and clicking a
//! node opens an in-page panel that reads the full memory on demand.
//!
//! Pan is a compositor translate on the `.graph-move` wrapper (the stage keeps
//! the clip, so the margin canvas slides through it); the bitmap is only
//! re-rastered when the travel crosses `PAN_STRIP_MAX` on an axis.
//! Nothing here is physics: positions come over the wire.

use std::collections::HashMap;

use leptos::html;
use leptos::prelude::*;
use leptos::reactive::wrappers::write::SignalSetter;
use serde::Deserialize;
use thaw::{
    Button, ButtonAppearance, DrawerHeader, DrawerHeaderTitle, DrawerHeaderTitleAction,
    DrawerModalType, DrawerPosition, DrawerSize, OverlayDrawer,
};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ResizeObserver};

use crate::api::auth::{AuthContext, read_marker_token};
use crate::api::envelope::ApiError;
use crate::api_request::{self, RequestSpec};
use crate::dialog_focus::trap_tab;
use crate::paths::{self, EndpointId};

// ---------------------------------------------------------------------------
// The wire shape. The node tuple's field order is the contract; there is no
// tag table and no per-node tag index.
// ---------------------------------------------------------------------------

/// `[id, x, y, projectIdx, typeIdx, pinned, degree, excerpt]`. `pinned` is the
/// integer `0` or `1` the server emits, never a JSON boolean — the wire type is
/// `GraphNodeDto`'s `u8`.
pub type GraphNode = (String, f32, f32, usize, usize, u8, u32, String);

/// One project index-space entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphProject {
    pub tag: String,
    pub label: String,
    pub count: u64,
}

/// The whole `GET /api/graph` payload.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphMap {
    pub version: String,
    pub nodes: Vec<GraphNode>,
    pub projects: Vec<GraphProject>,
    pub types: Vec<String>,
    pub edges: Vec<u32>,
    pub tag_edges: Vec<u32>,
}

/// The full memory `GET /api/memories/{id}` sends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphMemoryDetail {
    pub id: String,
    pub content: String,
    pub container_tag: String,
    pub project_name: String,
    pub memory_type: String,
    pub tags: Vec<String>,
    pub is_pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

// ---------------------------------------------------------------------------
// Step 8: the screen's pure core. None of this touches the DOM.
// ---------------------------------------------------------------------------

/// The base raster's hard pixel cap: 62 MB at 4 bytes per pixel.
pub const MAX_RASTER_PX: u64 = 15_500_000;

/// The hover overlay's own pixel cap: 32 MB at 4 bytes per pixel.
pub const OVL_MAX_PX: u64 = 8_000_000;

/// The pan trigger: a rebuild only past this fraction of the stage width.
pub const PAN_STRIP_MAX: f32 = 0.25;

/// The zoom clamp's floor.
pub const MIN_SCALE: f32 = 0.05;

/// The zoom clamp's ceiling.
pub const MAX_SCALE: f32 = 40.0;

/// CSS px per world unit, translation in CSS px. `scale` is clamped so
/// `to_world` never divides by zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub scale: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }
}

impl Transform {
    /// World point to stage-local CSS px.
    pub fn to_screen(&self, world: (f32, f32)) -> (f32, f32) {
        (
            world.0 * self.scale + self.tx,
            world.1 * self.scale + self.ty,
        )
    }

    /// Stage-local CSS px to world point.
    pub fn to_world(&self, screen: (f32, f32)) -> (f32, f32) {
        (
            (screen.0 - self.tx) / self.scale,
            (screen.1 - self.ty) / self.scale,
        )
    }

    /// Zoom by `factor` keeping the world point under `cursor` fixed.
    pub fn zoom_at(self, cursor: (f32, f32), factor: f32) -> Self {
        let scale = clamp_scale(self.scale * factor);
        let world = self.to_world(cursor);
        Self {
            scale,
            tx: cursor.0 - world.0 * scale,
            ty: cursor.1 - world.1 * scale,
        }
    }
}

/// Clamp a zoom scale into the supported range.
pub fn clamp_scale(scale: f32) -> f32 {
    scale.clamp(MIN_SCALE, MAX_SCALE)
}

/// The factor one wheel notch applies: up (negative `deltaY`) zooms in.
pub fn wheel_factor(delta_y: f32) -> f32 {
    (-delta_y * 0.0015).exp()
}

// ---------------------------------------------------------------------------
// The spin: the drag turns the plate, and every pick inverts the turn.
// ---------------------------------------------------------------------------

/// The drag's spin gain: 200 CSS px of travel reach the clamp.
pub const SPIN_PER_PX: f32 = 0.125;
/// The spin clamp, degrees either side of square.
pub const SPIN_MAX_DEG: f32 = 25.0;
/// The plate's tilt at full spin, degrees. Zero at rest.
pub const SPIN_TILT_DEG: f32 = 8.0;
/// The camera distance for the tilt's perspective.
pub const SPIN_PERSPECTIVE_PX: f32 = 2200.0;
/// The shipping look. `true` is B1 (perspective + tilt); `false` is the
/// documented escape hatch, a flat `scaleX(cos theta)` whose only 3D cue is the
/// sprite shading. Flip only after a live measurement on the target says so.
pub const SPIN_3D: bool = true;

/// The tilt at `theta`: 0 at rest, `SPIN_TILT_DEG` at the clamp. A constant
/// tilt would move every node at rest and break the published `matrix(...)`.
pub fn spin_tilt(theta_deg: f32) -> f32 {
    if !SPIN_3D {
        return 0.0;
    }
    SPIN_TILT_DEG * (theta_deg.abs() / SPIN_MAX_DEG).min(1.0)
}

/// The projection distance: the look's camera, or the affine arm's near-infinity.
pub fn spin_distance() -> f32 {
    if SPIN_3D { SPIN_PERSPECTIVE_PX } else { 1.0e6 }
}

/// Plane px, measured from the stage centre, to stage-local px relative to it.
pub fn spin_project(u: f32, v: f32, theta_deg: f32, tilt_deg: f32, d: f32) -> (f32, f32) {
    let (sin_t, cos_t) = theta_deg.to_radians().sin_cos();
    let (sin_p, cos_p) = tilt_deg.to_radians().sin_cos();
    let x1 = u * cos_t;
    let z1 = -u * sin_t;
    let y2 = v * cos_p - z1 * sin_p;
    let z2 = v * sin_p + z1 * cos_p;
    let s = d / (d - z2);
    (x1 * s, y2 * s)
}

/// The exact inverse of `spin_project`. `d` must be positive; `|theta| <= 25`
/// and `|tilt| <= 8` keep both cosines positive.
pub fn spin_unproject(x: f32, y: f32, theta_deg: f32, tilt_deg: f32, d: f32) -> (f32, f32) {
    if d <= 0.0 {
        return (x, y);
    }
    let (sin_t, cos_t) = theta_deg.to_radians().sin_cos();
    let (sin_p, cos_p) = tilt_deg.to_radians().sin_cos();
    let s = 1.0 + (y * (sin_p / cos_p) - x * (sin_t / cos_t) / cos_p) / d;
    (
        x / (cos_t * s),
        (y - x * (sin_t / cos_t) * sin_p) / (s * cos_p),
    )
}

/// The stage-local px a node is composited at under `theta` and the live pan.
pub fn spin_screen(
    world: (f32, f32),
    stage: (f32, f32),
    live: (f32, f32),
    t: Transform,
    theta_deg: f32,
) -> (f32, f32) {
    let (cx, cy) = (stage.0 / 2.0, stage.1 / 2.0);
    let u = world.0 * t.scale + t.tx + live.0 - cx;
    let v = world.1 * t.scale + t.ty + live.1 - cy;
    let (px, py) = spin_project(u, v, theta_deg, spin_tilt(theta_deg), spin_distance());
    (cx + px, cy + py)
}

/// Stage-local px to world under the spin: the inverse of `spin_screen`.
pub fn pick_world(
    screen: (f32, f32),
    stage: (f32, f32),
    live: (f32, f32),
    t: Transform,
    theta_deg: f32,
) -> (f32, f32) {
    let (cx, cy) = (stage.0 / 2.0, stage.1 / 2.0);
    let (u, v) = spin_unproject(
        screen.0 - cx,
        screen.1 - cy,
        theta_deg,
        spin_tilt(theta_deg),
        spin_distance(),
    );
    (
        (u + cx - live.0 - t.tx) / t.scale,
        (v + cy - live.1 - t.ty) / t.scale,
    )
}

/// Zoom keeping the world point under `cursor` fixed under the spin. The cursor
/// is unprojected once, so the anchor is exact at any rest angle; `t` must be
/// the live transform (the in-flight pan already folded into `tx`/`ty`).
pub fn zoom_at_spun(
    t: Transform,
    cursor: (f32, f32),
    stage: (f32, f32),
    theta_deg: f32,
    factor: f32,
) -> Transform {
    let (cx, cy) = (stage.0 / 2.0, stage.1 / 2.0);
    let (u, v) = spin_unproject(
        cursor.0 - cx,
        cursor.1 - cy,
        theta_deg,
        spin_tilt(theta_deg),
        spin_distance(),
    );
    let world = ((u + cx - t.tx) / t.scale, (v + cy - t.ty) / t.scale);
    let scale = clamp_scale(t.scale * factor);
    Transform {
        scale,
        tx: u + cx - world.0 * scale,
        ty: v + cy - world.1 * scale,
    }
}

/// The `.graph-move` transform. The pan translate is the last (innermost)
/// operation, so it is a plane-space pan: `tx += dx` stays exact at any angle.
/// At rest the string is exactly today's: any `perspective()` here would make
/// the computed transform a `matrix3d` even at theta 0 and move every
/// `matrix(1, 0, 0, 1, ...)` assertion in cases A, D and F.
pub fn spin_transform(dx: f32, dy: f32, theta_deg: f32) -> String {
    if theta_deg == 0.0 {
        return format!("translate3d({dx}px, {dy}px, 0)");
    }
    format!(
        "perspective({}px) rotateX({}deg) rotateY({theta_deg}deg) translate3d({dx}px, {dy}px, 0)",
        spin_distance(),
        spin_tilt(theta_deg)
    )
}

/// The CSS affine that shows a bitmap baked at `baked` under the live `live`,
/// for a canvas box whose left/top sit at `-margin_x` / `-margin_y`.
/// Returns (k, bx, by) for `translate3d(bx px, by px, 0) scale(k)`, applied
/// with `transform-origin: 0 0`.
///
/// The box is `css + 2 * margin` on each axis and sits at `-margin`, so the
/// margin must be passed per axis: the stage is never square and a single
/// margin is wrong by `(margin_x - margin_y) * (1 - k)`.
// ponytail: no magnification ceiling until the 150 ms debounce; a burst can
// magnify the bitmap past 4x before re-baking. Upgrade path: force an immediate
// redraw when `k` leaves `[0.25, 4]`.
pub fn preview_affine(
    baked: Transform,
    live: Transform,
    margin_x: f32,
    margin_y: f32,
) -> (f32, f32, f32) {
    if baked.scale <= 0.0 {
        return (1.0, 0.0, 0.0);
    }
    let k = live.scale / baked.scale;
    let bx = margin_x * (1.0 - k) + live.tx - k * baked.tx;
    let by = margin_y * (1.0 - k) + live.ty - k * baked.ty;
    (k, bx, by)
}

fn cell_of(x: f32, y: f32, cell: f32) -> (i32, i32) {
    ((x / cell).floor() as i32, (y / cell).floor() as i32)
}

/// A uniform grid over world points for hover hit-testing.
#[derive(Debug)]
pub struct Grid {
    cell: f32,
    cells: HashMap<(i32, i32), Vec<usize>>,
    points: Vec<(f32, f32)>,
}

impl Grid {
    /// Bucket `points` into square `cell`-sized cells.
    pub fn new(points: &[(f32, f32)], cell: f32) -> Self {
        let cell = if cell > 0.0 { cell } else { 1.0 };
        let mut cells: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (index, &(x, y)) in points.iter().enumerate() {
            cells.entry(cell_of(x, y, cell)).or_default().push(index);
        }
        Self {
            cell,
            cells,
            points: points.to_vec(),
        }
    }

    /// The nearest point within `radius` of `(x, y)` that `keep` accepts.
    /// A rejected point never shadows an accepted one: the scan keeps looking
    /// and returns the nearest accepted candidate, or `None`.
    pub fn hit_filtered(
        &self,
        x: f32,
        y: f32,
        radius: f32,
        keep: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let radius = radius.max(0.0);
        let span = (radius / self.cell).ceil() as i32;
        let (cx, cy) = cell_of(x, y, self.cell);
        let mut best: Option<(usize, f32)> = None;
        for gy in cy - span..=cy + span {
            for gx in cx - span..=cx + span {
                let Some(bucket) = self.cells.get(&(gx, gy)) else {
                    continue;
                };
                for &index in bucket {
                    if !keep(index) {
                        continue;
                    }
                    let (px, py) = self.points[index];
                    let distance = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
                    if distance <= radius && best.is_none_or(|(_, seen)| distance < seen) {
                        best = Some((index, distance));
                    }
                }
            }
        }
        best.map(|(index, _)| index)
    }

    /// The nearest point within `radius` of `(x, y)`, or `None`.
    pub fn hit(&self, x: f32, y: f32, radius: f32) -> Option<usize> {
        self.hit_filtered(x, y, radius, |_| true)
    }
}

/// Which nodes the project filter keeps. `None` keeps every node.
pub fn visible(projects: &[usize], filter: Option<usize>) -> Vec<bool> {
    match filter {
        None => vec![true; projects.len()],
        Some(project) => projects.iter().map(|&p| p == project).collect(),
    }
}

/// Whether the project filter keeps node `index`. The single rule shared by the
/// draw's `visible` and the pick: the project index is `GraphNode`'s slot 3.
pub fn keeps_node(map: &GraphMap, filter: Option<usize>, index: usize) -> bool {
    map.nodes
        .get(index)
        .is_some_and(|node| filter.is_none_or(|project| node.3 == project))
}

/// The neighbours of node `i` in a flat `u32` pair list, both directions.
pub fn neighbours(edges: &[u32], n: usize, i: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for pair in edges.as_chunks::<2>().0 {
        let (source, target) = (pair[0] as usize, pair[1] as usize);
        if source >= n || target >= n {
            continue;
        }
        if source == i {
            out.push(target);
        } else if target == i {
            out.push(source);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The edges whose both endpoints are visible.
pub fn visible_edges(edges: &[u32], visible: &[bool]) -> Vec<u32> {
    let mut out = Vec::new();
    for pair in edges.as_chunks::<2>().0 {
        let both = visible.get(pair[0] as usize).copied().unwrap_or(false)
            && visible.get(pair[1] as usize).copied().unwrap_or(false);
        if both {
            out.push(pair[0]);
            out.push(pair[1]);
        }
    }
    out
}

/// The one detail read a node selection issues.
pub fn detail_request(id: &str) -> RequestSpec {
    let template = paths::endpoint(EndpointId::GetMemory).template;
    RequestSpec::get(paths::fill(template, id))
}

/// One raster plan: the stage's bitmap size and its memory footprint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterPlan {
    pub w: u32,
    pub h: u32,
    pub base_dpr: f32,
    pub overlay_dpr: f32,
    pub px_per_world: f32,
    /// The mount transform's scale: CSS px per world unit. `fit` maps the
    /// 4000-unit world onto the stage's short side; `px_per_world` is the same
    /// ratio in *device* pixels (`fit * base_dpr`) and is not the transform.
    pub fit: f32,
    pub mem_mb: f64,
    /// The pan margin baked around the stage on each axis, in CSS px
    /// (`PAN_STRIP_MAX * css_w` / `* css_h`).
    pub margin_x: f32,
    pub margin_y: f32,
    /// The stage's client box the plan was made from, so `draw_base` never
    /// re-reads the DOM.
    pub css_w: f32,
    pub css_h: f32,
}

/// The dpr ladder, highest first.
const RUNGS: [f64; 4] = [2.0, 1.5, 1.25, 1.0];

/// The [RASTER SPEC] expression: one `sqrt` bound over the margin box.
pub fn raster_plan(css_w: f32, css_h: f32, device_dpr: f32) -> RasterPlan {
    let cw = css_w.max(1.0);
    let ch = css_h.max(1.0);
    // The strip each axis can travel before a re-base; the bitmap is the stage
    // plus one strip on every side (1.5x per axis, 2.25x the area).
    let margin_x = PAN_STRIP_MAX * cw;
    let margin_y = PAN_STRIP_MAX * ch;
    let w = (cw + 2.0 * margin_x) as f64;
    let h = (ch + 2.0 * margin_y) as f64;
    let requested = (device_dpr as f64).min(2.0);
    let cap = MAX_RASTER_PX as f64;
    let overlay_cap = OVL_MAX_PX as f64;

    let rung = RUNGS
        .iter()
        .copied()
        .find(|&r| r <= requested && (w * r).floor() * (h * r).floor() <= cap)
        .unwrap_or(1.0);
    let base_dpr = rung.min((cap / (w * h)).sqrt());
    let bw = (w * base_dpr).floor();
    let bh = (h * base_dpr).floor();
    let overlay_dpr = base_dpr.min((overlay_cap / (cw as f64 * ch as f64)).sqrt());
    let ow = (cw as f64 * overlay_dpr).floor();
    let oh = (ch as f64 * overlay_dpr).floor();
    let mem_mb = (4.0 * bw * bh + 4.0 * ow * oh) / 1e6 + 10.0;

    let fit = (cw as f64).min(ch as f64) / 4000.0;
    RasterPlan {
        w: bw as u32,
        h: bh as u32,
        margin_x,
        margin_y,
        css_w: cw,
        css_h: ch,
        base_dpr: base_dpr as f32,
        overlay_dpr: overlay_dpr as f32,
        px_per_world: (fit * base_dpr) as f32,
        fit: fit as f32,
        mem_mb,
    }
}

/// The overlay bitmap's device size: the stage's css box times the overlay dpr,
/// floored, never below one pixel.
pub fn overlay_px(stage_css: (f32, f32), overlay_dpr: f32) -> (u32, u32) {
    let (width, height) = stage_css;
    (
        (width * overlay_dpr).floor().max(1.0) as u32,
        (height * overlay_dpr).floor().max(1.0) as u32,
    )
}

/// Whether the live pan travel crosses the strip budget: rebuild when the travel
/// is strictly greater than the margin on an axis; travel exactly equal to the
/// margin puts the leading edge on the bitmap's last pixel, so there is no band
/// yet and no rebuild.
pub fn pan_needs_rebuild(dx: f32, dy: f32, css_w: f32, css_h: f32) -> bool {
    dx.abs() > PAN_STRIP_MAX * css_w || dy.abs() > PAN_STRIP_MAX * css_h
}

/// What caused a raster rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebuildCause {
    Pan,
    Payload,
    Filter,
    Layer,
    Zoom,
    Resize,
}

/// The published rebuild counter: pan re-bases only, never a redraw.
pub fn rebuilds_after(cause: RebuildCause, counter: u32) -> u32 {
    match cause {
        RebuildCause::Pan => counter + 1,
        RebuildCause::Payload
        | RebuildCause::Filter
        | RebuildCause::Layer
        | RebuildCause::Zoom
        | RebuildCause::Resize => counter,
    }
}

/// The edge layer the toggle selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Knn,
    Tags,
}

impl Layer {
    /// The other layer.
    pub fn toggled(self) -> Self {
        match self {
            Layer::Knn => Layer::Tags,
            Layer::Tags => Layer::Knn,
        }
    }
}

// ---------------------------------------------------------------------------
// Step 9: the canvas component and the detail panel.
// ---------------------------------------------------------------------------

/// The detail read's four non-idle states.
#[derive(Debug, Clone, PartialEq)]
enum DetailState {
    Idle,
    Loading,
    Ready(GraphMemoryDetail),
    Removed,
    Failed,
}

/// The pointer state a drag needs, outside the reactive graph.
#[derive(Debug, Default, Clone, Copy)]
pub struct DragState {
    active: bool,
    moved: bool,
    start: (f32, f32),
    base: (f32, f32),
}

impl DragState {
    /// Start a drag `at` (client coords) from the current live `drag` value.
    pub fn begin(&mut self, at: (f32, f32), live: (f32, f32)) {
        self.active = true;
        self.moved = false;
        self.start = at;
        self.base = live;
    }

    /// The travel since the last (re)base point. `base` is the `drag` value at
    /// the last (re)base and `start` the client coords at that instant, so
    /// `base + current - start` is the travel since the last commit — never
    /// since `pointerdown`. Every site that zeroes `drag` must call `rebase`.
    pub fn travel(&self, current: (f32, f32)) -> (f32, f32) {
        (
            self.base.0 + current.0 - self.start.0,
            self.base.1 + current.1 - self.start.1,
        )
    }

    /// The commit point: the origin moves to `at`, the base is the reset value.
    pub fn rebase(&mut self, at: (f32, f32)) {
        self.start = at;
        self.base = (0.0, 0.0);
    }
}

fn device_dpr() -> f32 {
    web_sys::window()
        .map(|window| window.device_pixel_ratio() as f32)
        .unwrap_or(1.0)
}

fn redraw(render: RwSignal<u32>, rebuilds: RwSignal<u32>, cause: RebuildCause) {
    render.update(|count| *count += 1);
    rebuilds.update(|count| *count = rebuilds_after(cause, *count));
}

fn after_ms(ms: i32, action: impl FnOnce() + 'static) {
    let callback = Closure::once_into_js(action);
    if let Some(window) = web_sys::window() {
        let _ = window
            .set_timeout_with_callback_and_timeout_and_arguments_0(callback.unchecked_ref(), ms);
    }
}

/// One size observation's effect on the mount-fit latch: the plan to store and
/// the scale to adopt, if any. An unusable box (<= 1 px on a side, e.g. a hidden
/// or zero-layout first frame) must leave the latch free — consuming it here
/// pins the graph at scale 1 for the rest of the session (H7), so nothing is
/// stored and the next usable observation still fits.
pub fn observe_size(
    previous: Option<RasterPlan>,
    width: f32,
    height: f32,
    device_dpr: f32,
) -> (Option<RasterPlan>, Option<f32>) {
    if width <= 1.0 || height <= 1.0 {
        return (previous, None);
    }
    let next = raster_plan(width, height, device_dpr);
    let fit = previous.is_none().then_some(next.fit);
    (Some(next), fit)
}

/// Read the stage's client rect, re-plan the raster and request the redraw.
fn publish_size(
    stage: &web_sys::Element,
    stage_box: (RwSignal<f32>, RwSignal<f32>),
    plan: RwSignal<Option<RasterPlan>>,
    transform: RwSignal<Transform>,
    render: RwSignal<u32>,
    rebuilds: RwSignal<u32>,
    cause: RebuildCause,
) {
    let (stage_w, stage_h) = stage_box;
    let width = stage.client_width().max(1) as f32;
    let height = stage.client_height().max(1) as f32;
    stage_w.set(width);
    stage_h.set(height);
    let (stored, fit) = observe_size(plan.get_untracked(), width, height, device_dpr());
    if let Some(next) = stored {
        plan.set(Some(next));
    }
    // ponytail: one mount fit from the stage's own box; a later resize keeps the
    // transform (RebuildCause::Resize). Upgrade path: refit behind an explicit
    // "reset view" control. No centring translate: `fit` already puts the
    // 4000-unit world inside the short side, and `tx = 0` is pinned.
    if let Some(scale) = fit {
        transform.set(Transform {
            scale,
            tx: 0.0,
            ty: 0.0,
        });
    }
    redraw(render, rebuilds, cause);
}

fn css_colour(element: &web_sys::Element, name: &str) -> String {
    web_sys::window()
        .and_then(|window| window.get_computed_style(element).ok().flatten())
        .and_then(|style| style.get_property_value(name).ok())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "#888888".to_string())
}

fn context(canvas: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok())
}

fn screen_point(node: &GraphNode, scale: f64, tx: f64, ty: f64, dpr: f64) -> (f64, f64) {
    (
        (node.1 as f64 * scale + tx) * dpr,
        (node.2 as f64 * scale + ty) * dpr,
    )
}

fn draw_base(
    canvas: &HtmlCanvasElement,
    map: &GraphMap,
    plan: &RasterPlan,
    transform: Transform,
    layer: Layer,
    filter: Option<usize>,
    stage: Option<&web_sys::Element>,
) {
    // The canvas box is the stage plus one strip per side, offset to
    // `-margin`, so the bitmap slides through the stage's clip during a pan.
    // The box comes from the plan's css box, never `w / base_dpr` (a floor error).
    let box_w = plan.css_w + 2.0 * plan.margin_x;
    let box_h = plan.css_h + 2.0 * plan.margin_y;
    let style = web_sys::HtmlElement::style(canvas);
    let _ = style.set_property("left", &format!("{}px", -plan.margin_x));
    let _ = style.set_property("top", &format!("{}px", -plan.margin_y));
    let _ = style.set_property("width", &format!("{box_w}px"));
    let _ = style.set_property("height", &format!("{box_h}px"));
    let _ = style.set_property("right", "auto");
    let _ = style.set_property("bottom", "auto");
    canvas.set_width(plan.w);
    canvas.set_height(plan.h);
    let Some(ctx) = context(canvas) else {
        return;
    };

    let dpr = plan.base_dpr as f64;
    let scale = transform.scale as f64;
    // The margin is baked into the bitmap, so the draw adds it to the translate.
    let (tx, ty) = (
        transform.tx as f64 + plan.margin_x as f64,
        transform.ty as f64 + plan.margin_y as f64,
    );
    ctx.clear_rect(0.0, 0.0, plan.w as f64, plan.h as f64);

    let colour = stage.map_or_else(|| "#888888".to_string(), |el| css_colour(el, "--text"));
    let projects: Vec<usize> = map.nodes.iter().map(|node| node.3).collect();
    let shown = visible(&projects, filter);
    let edges = match layer {
        Layer::Knn => map.edges.as_slice(),
        Layer::Tags => map.tag_edges.as_slice(),
    };

    ctx.set_global_alpha(0.08);
    ctx.set_stroke_style_str(&colour);
    ctx.set_line_width(dpr.max(1.0));
    ctx.begin_path();
    for pair in edges.as_chunks::<2>().0 {
        let (source, target) = (pair[0] as usize, pair[1] as usize);
        if !shown.get(source).copied().unwrap_or(false)
            || !shown.get(target).copied().unwrap_or(false)
        {
            continue;
        }
        let (sx, sy) = screen_point(&map.nodes[source], scale, tx, ty, dpr);
        let (ex, ey) = screen_point(&map.nodes[target], scale, tx, ty, dpr);
        ctx.move_to(sx, sy);
        ctx.line_to(ex, ey);
    }
    ctx.stroke();

    ctx.set_global_alpha(0.85);
    // A3 bead: an offset shadow disc under the node's own colour, so the dot
    // reads as a sphere on the tilted plate. Step 1a measured 4.0 ms median for
    // 6,399 nodes (bare disc 2.1 ms; seven-sprite blit 547.7 ms) on this raster
    // shape, so the bead is the shipping look.
    for (index, node) in map.nodes.iter().enumerate() {
        if !shown.get(index).copied().unwrap_or(false) {
            continue;
        }
        let radius = (2.0 + (node.6 as f32).sqrt().min(6.0)) as f64 * dpr;
        let (x, y) = screen_point(node, scale, tx, ty, dpr);
        ctx.set_fill_style_str("rgba(40, 40, 40, 0.55)");
        ctx.begin_path();
        let _ = ctx.arc(x + dpr, y + dpr, radius, 0.0, std::f64::consts::TAU);
        ctx.fill();
        ctx.set_fill_style_str(&colour);
        ctx.begin_path();
        let _ = ctx.arc(x, y, radius * 0.9, 0.0, std::f64::consts::TAU);
        ctx.fill();
    }
}

fn draw_overlay(
    canvas: &HtmlCanvasElement,
    map: Option<&GraphMap>,
    plan: &RasterPlan,
    stage_css: (f32, f32),
    transform: Transform,
    marks: &[usize],
    stage: Option<&web_sys::Element>,
) {
    // ponytail: the overlay stays stage-sized, so during a large pan the ring of
    // a node in the revealed band is clipped until the settle redraw. Upgrade
    // path: grow the overlay box by the same margin.
    let (ow, oh) = overlay_px(stage_css, plan.overlay_dpr);
    // Reallocating a canvas clears it; only touch the backing store when its
    // size actually changed.
    if canvas.width() != ow || canvas.height() != oh {
        canvas.set_width(ow);
        canvas.set_height(oh);
    }
    let Some(ctx) = context(canvas) else {
        return;
    };

    let dpr = plan.overlay_dpr as f64;
    let scale = transform.scale as f64;
    let (tx, ty) = (transform.tx as f64, transform.ty as f64);
    ctx.clear_rect(0.0, 0.0, ow as f64, oh as f64);

    let colour = stage.map_or_else(|| "#888888".to_string(), |el| css_colour(el, "--accent"));
    ctx.set_stroke_style_str(&colour);
    ctx.set_line_width(1.5 * dpr);
    let Some(map) = map else {
        return;
    };
    for &index in marks {
        let Some(node) = map.nodes.get(index) else {
            continue;
        };
        let (x, y) = screen_point(node, scale, tx, ty, dpr);
        ctx.begin_path();
        let _ = ctx.arc(x, y, 6.0 * dpr, 0.0, std::f64::consts::TAU);
        ctx.stroke();
    }
}

/// The graph screen's root panel.
#[component]
pub fn GraphPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };

    let map = RwSignal::new(None::<GraphMap>);
    let load_error = RwSignal::new(false);
    let transform = RwSignal::new(Transform::default());
    let filter = RwSignal::new(None::<usize>);
    let layer = RwSignal::new(Layer::Knn);
    let selected = RwSignal::new(None::<usize>);
    let hover = RwSignal::new(None::<usize>);
    let drag = RwSignal::new((0.0f32, 0.0f32));
    // The plate's spin angle in degrees, written by a drag and read only by the
    // compositor (via `spin_transform`), the tooltip and the pick inverse.
    let theta = RwSignal::new(0.0f32);
    // The gesture's mode, latched at pointerdown: a drag never changes meaning
    // under the hand. Touch pans — there is no shift key on a touch screen.
    let spin_mode = StoredValue::new(false);
    let theta0 = StoredValue::new(0.0f32);
    let rebuilds = RwSignal::new(0u32);
    let render = RwSignal::new(0u32);
    // The last base-bitmap rebuild's wall time in integer ms, exposed as
    // `data-rebuild-ms` for AC6(d). `js_sys::Date::now()` is integer ms — enough
    // at 6k nodes — and a `u32` string keeps float formatting out of the bundle.
    let rebuild_ms = RwSignal::new(0u32);
    let stage_w = RwSignal::new(0.0f32);
    let stage_h = RwSignal::new(0.0f32);
    let plan = RwSignal::new(None::<RasterPlan>);
    // The transform the base bitmap was last baked at; the preview effect reads
    // it to map that bitmap onto the live transform between bakes. Created
    // before the base effect so the bake write re-triggers the preview.
    let baked = RwSignal::new(None::<Transform>);
    let grid = RwSignal::new(None::<Grid>);
    let detail = RwSignal::new(DetailState::Idle);
    let detail_id = RwSignal::new(None::<String>);
    let zoom_seq = StoredValue::new(0u32);
    let drag_state = StoredValue::new(DragState::default());

    let base_ref = NodeRef::<html::Canvas>::new();
    let overlay_ref = NodeRef::<html::Canvas>::new();
    let stage_ref = NodeRef::<html::Div>::new();
    // The pan translate lives here, one level below the clipped stage: an
    // element's clip is applied in its own space and then the whole result is
    // transformed, so a translated clipped stage would cut the margin away.
    let move_ref = NodeRef::<html::Div>::new();

    // The one state-clearing path: the surface close and the project filter both
    // land here, so nothing can be left selected without a detail (or the
    // reverse).
    let clear_selection = move || {
        selected.set(None);
        detail.set(DetailState::Idle);
        detail_id.set(None);
    };
    // The drawer's read half: open iff a detail read is in flight or done.
    // Derived, never a second boolean, so thaw's own close (Esc) cannot desync it.
    // A `Memo`, not `Signal::derive`: thaw's FocusTrap deactivates its Esc
    // listener whenever its `active` effect runs again with an unchanged `true`
    // (overlay_drawer -> FocusTrap `else { deactivate() }`). A plain derived
    // signal re-notifies on every `detail` transition (Loading -> Ready), which
    // removed Esc after the fetch; a `Memo<bool>` notifies only on a real change.
    let drawer_open = Memo::new(move |_| !matches!(detail.get(), DetailState::Idle));
    let drawer_ref = NodeRef::<html::Div>::new();
    // The write half: thaw only ever writes `false` (Esc; the header button calls
    // the same setter). Clears the selection and hands focus back to the stage
    // without moving the page: `focus()` on an off-screen element scrolls it in.
    let close_drawer = move || {
        clear_selection();
        let scroll = web_sys::window().map_or((0.0, 0.0), |w| {
            (w.scroll_x().unwrap_or(0.0), w.scroll_y().unwrap_or(0.0))
        });
        if let Some(stage) = stage_ref.get_untracked() {
            let _ = stage.focus();
        }
        if let Some(window) = web_sys::window() {
            window.scroll_to_with_x_and_y(scroll.0, scroll.1);
        }
    };
    let set_drawer_open = SignalSetter::map(move |open: bool| {
        if !open {
            close_drawer();
        }
    });
    // thaw's FocusTrap never moves focus into the surface (measured:
    // thaw_components-0.3.2/src/focus_trap/mod.rs), so the screen does. The ref
    // loads a tick after `open` flips, hence the one retry.
    let focus_drawer = move || {
        // A close between the open and either retry must win: focusing a
        // hidden drawer drops the caret to `<body>` and undoes close_drawer's
        // hand-back to the stage (measured flake in R14).
        if drawer_open.get_untracked()
            && let Some(el) = drawer_ref.get_untracked()
        {
            let _ = el.focus();
        }
    };
    Effect::new(move |_| {
        if drawer_open.get() {
            after_ms(0, move || {
                if drawer_ref.get_untracked().is_none() {
                    after_ms(16, focus_drawer);
                } else {
                    focus_drawer();
                }
            });
        }
    });

    // One whole-store read on mount; the payload never refreshes itself.
    leptos::task::spawn_local({
        let auth = auth.clone();
        async move {
            let spec = RequestSpec::get(paths::endpoint(EndpointId::GetGraph).template);
            match api_request::request::<GraphMap>(&spec, &auth).await {
                Ok(payload) => {
                    let points: Vec<(f32, f32)> =
                        payload.nodes.iter().map(|node| (node.1, node.2)).collect();
                    grid.set(Some(Grid::new(&points, 32.0)));
                    map.set(Some(payload));
                    redraw(render, rebuilds, RebuildCause::Payload);
                }
                Err(_) => load_error.set(true),
            }
        }
    });

    // The base raster. Reads `transform` untracked so a wheel tick only redraws
    // when its debounce or a re-base bumps `render`.
    Effect::new(move |_| {
        render.get();
        let Some(payload) = map.get_untracked() else {
            return;
        };
        let Some(raster) = plan.get_untracked() else {
            return;
        };
        let Some(canvas) = base_ref.get() else {
            return;
        };
        let stage: Option<web_sys::Element> = stage_ref.get().map(Into::into);
        let started = js_sys::Date::now();
        draw_base(
            &canvas,
            &payload,
            &raster,
            transform.get_untracked(),
            layer.get_untracked(),
            filter.get_untracked(),
            stage.as_ref(),
        );
        rebuild_ms.set((js_sys::Date::now() - started) as u32);
        baked.set(Some(transform.get_untracked()));
    });

    // The live zoom preview: show the baked bitmap under the live transform
    // until the debounce re-bakes it. Writes `transform` on the base canvas,
    // never in the draw path (two writers is a trap).
    Effect::new(move |_| {
        let (Some(baked_t), Some(canvas)) = (baked.get(), base_ref.get()) else {
            return;
        };
        let live = transform.get();
        let (margin_x, margin_y) = plan
            .get_untracked()
            .map_or((0.0, 0.0), |raster| (raster.margin_x, raster.margin_y));
        let (k, bx, by) = preview_affine(baked_t, live, margin_x, margin_y);
        let _ = web_sys::HtmlElement::style(&canvas).set_property(
            "transform",
            &format!("translate3d({bx}px, {by}px, 0) scale({k})"),
        );
    });

    // The hover/selection ring tracks the base without re-rastering it. `plan`
    // and the stage box are tracked so the first paint and every resize re-size
    // the overlay; the payload is not required (overlay_px needs no map), so a
    // missing payload clears instead of returning.
    Effect::new(move |_| {
        let marks: Vec<usize> = {
            let mut marks = Vec::new();
            if let Some(index) = hover.get() {
                marks.push(index);
            }
            if let Some(index) = selected.get()
                && !marks.contains(&index)
            {
                marks.push(index);
            }
            marks
        };
        let t = transform.get();
        let Some(raster) = plan.get() else {
            return;
        };
        let Some(canvas) = overlay_ref.get() else {
            return;
        };
        let stage: Option<web_sys::Element> = stage_ref.get().map(Into::into);
        let payload = map.get_untracked();
        draw_overlay(
            &canvas,
            payload.as_ref(),
            &raster,
            (stage_w.get(), stage_h.get()),
            t,
            &marks,
            stage.as_ref(),
        );
    });

    // The stage's client rect drives the plan — never the window's.
    Effect::new(move |_| {
        let Some(stage) = stage_ref.get() else {
            return;
        };
        let element: web_sys::Element = stage.clone().into();
        let observed = element.clone();
        let callback = Closure::<dyn FnMut(js_sys::Array, ResizeObserver)>::new(
            move |_entries: js_sys::Array, _observer: ResizeObserver| {
                publish_size(
                    &observed,
                    (stage_w, stage_h),
                    plan,
                    transform,
                    render,
                    rebuilds,
                    RebuildCause::Resize,
                );
            },
        );
        if let Ok(observer) = ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            observer.observe(&element);
            on_cleanup(move || observer.disconnect());
        }
        let _keep_alive = StoredValue::new_local(callback);
        publish_size(
            &element,
            (stage_w, stage_h),
            plan,
            transform,
            render,
            rebuilds,
            RebuildCause::Resize,
        );
    });

    // The pan translate lives on the `.graph-move` wrapper, so both canvases
    // move while the stage's clip stays put in stage space. At rest
    // `spin_transform` returns exactly the shipped `translate3d(dx, dy, 0)`.
    Effect::new(move |_| {
        let (dx, dy) = drag.get();
        if let Some(wrapper) = move_ref.get() {
            let style = web_sys::HtmlElement::style(&wrapper);
            let _ = style.set_property("transform", &spin_transform(dx, dy, theta.get()));
        }
    });

    // Stage-local pointer CSS px from client coords. The base canvas is no
    // longer stage-aligned, so `event.offset_x()` is not the stage cursor;
    // `client - stage rect` is.
    let stage_cursor = move |client: (f32, f32)| {
        stage_ref.get().map_or(client, |stage| {
            let rect = stage.get_bounding_client_rect();
            (client.0 - rect.left() as f32, client.1 - rect.top() as f32)
        })
    };

    let hit_at = move |offset: (f32, f32)| {
        let t = transform.get_untracked();
        // The pick inverts the composited spin, so a click at 25 deg lands on
        // the node under the cursor. The disc is 8 plane px in world units; its
        // screen footprint is 5.6-11.6 px at the clamp, so it is the
        // world-nearest node, not necessarily the screen-nearest.
        let world = pick_world(
            offset,
            (stage_w.get_untracked(), stage_h.get_untracked()),
            drag.get_untracked(),
            t,
            theta.get_untracked(),
        );
        let radius = 8.0 / t.scale;
        let filter = filter.get_untracked();
        grid.with_untracked(|grid| {
            grid.as_ref().and_then(|grid| {
                grid.hit_filtered(world.0, world.1, radius, |index| {
                    map.with_untracked(|payload| {
                        payload
                            .as_ref()
                            .is_some_and(|payload| keeps_node(payload, filter, index))
                    })
                })
            })
        })
    };

    let select_node = move |index: usize| {
        let Some((id, _)) = map.with_untracked(|payload| {
            payload
                .as_ref()
                .and_then(|payload| payload.nodes.get(index))
                .map(|node| (node.0.clone(), ()))
        }) else {
            return;
        };
        selected.set(Some(index));
        detail.set(DetailState::Loading);
        detail_id.set(Some(id.clone()));
        let auth = auth.clone();
        let detail_id = detail_id;
        leptos::task::spawn_local(async move {
            let spec = detail_request(&id);
            match api_request::request::<GraphMemoryDetail>(&spec, &auth).await {
                Ok(body) => {
                    if detail_id.get_untracked().as_deref() != Some(id.as_str()) {
                        return;
                    }
                    detail.set(DetailState::Ready(body));
                }
                Err(error) => {
                    if detail_id.get_untracked().as_deref() != Some(id.as_str()) {
                        return;
                    }
                    detail.set(match error {
                        ApiError::Server { status: 404, .. } => DetailState::Removed,
                        _ => DetailState::Failed,
                    });
                }
            }
        });
    };

    let commit_pan = move |dx: f32, dy: f32, current: (f32, f32)| {
        transform.update(|transform| {
            transform.tx += dx;
            transform.ty += dy;
        });
        drag.set((0.0, 0.0));
        drag_state.update_value(|state| state.rebase(current));
        redraw(render, rebuilds, RebuildCause::Pan);
    };

    let on_down = move |event: leptos::ev::PointerEvent| {
        event.prevent_default();
        let at = (event.client_x() as f32, event.client_y() as f32);
        let live = drag.get_untracked();
        drag_state.update_value(|state| state.begin(at, live));
        // Latched here: shift pressed mid-gesture changes nothing, and a touch
        // drag pans because a touch screen has no shift key.
        let spin = !event.shift_key() && event.pointer_type() != "touch";
        spin_mode.set_value(spin);
        theta0.set_value(theta.get_untracked());
    };

    let on_move = move |event: leptos::ev::PointerEvent| {
        let current = (event.client_x() as f32, event.client_y() as f32);
        let active = drag_state.with_value(|state| state.active);
        if active {
            let travel = drag_state.with_value(|state| state.travel(current));
            drag_state.update_value(|state| {
                state.moved = state.moved || travel.0.abs() > 3.0 || travel.1.abs() > 3.0;
            });
            if spin_mode.get_value() {
                theta.set(
                    (theta0.get_value() + travel.0 * SPIN_PER_PX)
                        .clamp(-SPIN_MAX_DEG, SPIN_MAX_DEG),
                );
                // Fall through to the hover pick so the tooltip follows the
                // turning plane.
            } else {
                // Both endpoints go through `stage_cursor`: `DragState::travel`
                // is client px while the unprojection needs stage-local px, and
                // converting one endpoint only leaves the plane origin off by
                // `rect.left`. The result is a plane-space delta, because
                // `commit_pan` adds it to `tx`/`ty` and the translate is
                // innermost in `spin_transform`.
                let centre = (stage_w.get_untracked() / 2.0, stage_h.get_untracked() / 2.0);
                let theta_now = theta.get_untracked();
                let at = |local: (f32, f32)| {
                    spin_unproject(
                        local.0 - centre.0,
                        local.1 - centre.1,
                        theta_now,
                        spin_tilt(theta_now),
                        spin_distance(),
                    )
                };
                let start_local = stage_cursor(drag_state.with_value(|state| state.start));
                let now_local = stage_cursor(current);
                let base = drag_state.with_value(|state| state.base);
                let (dx, dy) = (
                    base.0 + at(now_local).0 - at(start_local).0,
                    base.1 + at(now_local).1 - at(start_local).1,
                );
                drag.set((dx, dy));
                if pan_needs_rebuild(dx, dy, stage_w.get_untracked(), stage_h.get_untracked()) {
                    commit_pan(dx, dy, current);
                }
                return;
            }
        }
        let next = hit_at(stage_cursor(current));
        if hover.get_untracked() != next {
            hover.set(next);
        }
    };

    let on_up = move |event: leptos::ev::PointerEvent| {
        if !drag_state.with_value(|state| state.active) {
            return;
        }
        let current = (event.client_x() as f32, event.client_y() as f32);
        let moved = drag_state.with_value(|state| state.moved);
        if moved {
            // Settle: fold the residual into the transform and reset the
            // wrapper in one batch with the draw. A zero residual must not
            // redraw (a mid-drag re-base already consumed the travel). A spin
            // committed nothing — `drag` stayed 0.
            if !spin_mode.get_value() {
                // Commit the plane delta (`drag`), never `DragState::travel`:
                // travel is client px, and at 25 deg 200 px of screen drag is
                // 230.5 plane px.
                let (dx, dy) = drag.get_untracked();
                if dx != 0.0 || dy != 0.0 {
                    commit_pan(dx, dy, current);
                }
            }
        } else if let Some(index) = hit_at(stage_cursor(current)) {
            select_node(index);
        }
        // Cleared on both paths: `on_move` gates only on `active`, so a settle
        // that left it set would make the next plain hover pan.
        drag_state.update_value(|state| state.active = false);
    };

    let on_leave = move |_event: leptos::ev::PointerEvent| {
        if hover.get_untracked().is_some() {
            hover.set(None);
        }
    };

    let on_wheel = move |event: leptos::ev::WheelEvent| {
        event.prevent_default();
        let factor = wheel_factor(event.delta_y() as f32);
        let cursor = stage_cursor((event.client_x() as f32, event.client_y() as f32));
        let live = {
            let (dx, dy) = drag.get_untracked();
            let t = transform.get_untracked();
            Transform {
                scale: t.scale,
                tx: t.tx + dx,
                ty: t.ty + dy,
            }
        };
        transform.set(zoom_at_spun(
            live,
            cursor,
            (stage_w.get_untracked(), stage_h.get_untracked()),
            theta.get_untracked(),
            factor,
        ));
        drag.set((0.0, 0.0));
        if drag_state.with_value(|state| state.active) {
            let at = (event.client_x() as f32, event.client_y() as f32);
            drag_state.update_value(|state| state.rebase(at));
        }
        zoom_seq.update_value(|sequence| *sequence += 1);
        let mine = zoom_seq.get_value();
        after_ms(150, move || {
            if zoom_seq.get_value() == mine {
                redraw(render, rebuilds, RebuildCause::Zoom);
            }
        });
    };

    let node_count =
        move || map.with(|payload| payload.as_ref().map_or(0, |payload| payload.nodes.len()));
    let edge_count = move || {
        let selected_layer = layer.get();
        map.with(|payload| {
            payload.as_ref().map_or(0, |payload| match selected_layer {
                Layer::Knn => payload.edges.len() / 2,
                Layer::Tags => payload.tag_edges.len() / 2,
            })
        })
    };
    let visible_count = move || {
        let active = filter.get();
        map.with(|payload| {
            payload.as_ref().map_or(0, |payload| {
                let projects: Vec<usize> = payload.nodes.iter().map(|node| node.3).collect();
                visible(&projects, active)
                    .iter()
                    .filter(|shown| **shown)
                    .count()
            })
        })
    };
    let stage_width = move || stage_w.get().round() as i64;
    let stage_height = move || stage_h.get().round() as i64;
    let raster_px = move || plan.get().map_or(0, |plan| plan.w as u64 * plan.h as u64);
    let mem_mb = move || plan.get().map(|plan| format!("{:.1}", plan.mem_mb));
    let strip_px = move || {
        let (dx, dy) = drag.get();
        dx.abs().max(dy.abs()).round() as i64
    };
    let offset_x = move || {
        let (dx, _) = drag.get();
        (transform.get().tx + dx).round() as i64
    };
    let offset_y = move || {
        let (_, dy) = drag.get();
        (transform.get().ty + dy).round() as i64
    };
    let scale = move || format!("{}", transform.get().scale);
    let dpr = move || format!("{}", device_dpr());
    // Observability for the CDP harness: draws, the plan's dprs and margins.
    let draws = move || render.get().to_string();
    let base_dpr = move || {
        plan.get()
            .map_or_else(String::new, |plan| format!("{}", plan.base_dpr))
    };
    let overlay_dpr = move || {
        plan.get()
            .map_or_else(String::new, |plan| format!("{}", plan.overlay_dpr))
    };
    let margin_x = move || {
        plan.get()
            .map_or_else(String::new, |plan| format!("{}", plan.margin_x))
    };
    let margin_y = move || {
        plan.get()
            .map_or_else(String::new, |plan| format!("{}", plan.margin_y))
    };

    let filter_row = move || {
        let options: Vec<(usize, String)> = map.with(|payload| {
            payload.as_ref().map_or_else(Vec::new, |payload| {
                payload
                    .projects
                    .iter()
                    .enumerate()
                    .map(|(index, project)| (index, project.label.clone()))
                    .collect()
            })
        });
        let value = filter.get();
        view! {
            <label class="graph-filter">
                <span>"Project"</span>
                <select
                    data-testid="graph-project-filter"
                    prop:value=move || value.map(|index| index.to_string()).unwrap_or_default()
                    on:change=move |event: leptos::ev::Event| {
                        let next = event_target_value(&event).parse::<usize>().ok();
                        filter.set(next);
                        hover.set(None);
                        let kept = selected.get_untracked().is_some_and(|index| {
                            map.with_untracked(|payload| {
                                payload
                                    .as_ref()
                                    .is_some_and(|payload| keeps_node(payload, next, index))
                            })
                        });
                        if !kept {
                            clear_selection();
                        }
                        redraw(render, rebuilds, RebuildCause::Filter);
                    }
                >
                    <option value="">"All projects"</option>
                    {options
                        .into_iter()
                        .map(|(index, label)| {
                            view! { <option value=index.to_string()>{label}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
            <button
                type="button"
                data-testid="graph-layer-toggle"
                on:click=move |_event| {
                    layer.update(|current| *current = current.toggled());
                    redraw(render, rebuilds, RebuildCause::Layer);
                }
            >
                {move || match layer.get() {
                    Layer::Knn => "Edges: nearest neighbours",
                    Layer::Tags => "Edges: shared tags",
                }}
            </button>
        }
    };

    let tooltip = move || {
        let Some(index) = hover.get() else {
            return ().into_any();
        };
        let Some(text) = map.with(|payload| {
            payload
                .as_ref()
                .and_then(|payload| payload.nodes.get(index))
                .map(|node| node.7.clone())
        }) else {
            return ().into_any();
        };
        let t = transform.get();
        let Some(node) =
            map.with(|payload| payload.as_ref().and_then(|p| p.nodes.get(index)).cloned())
        else {
            return ().into_any();
        };
        // The tooltip is a sibling of `.graph-move`, so it needs the forward
        // projection; it reads `theta` tracked or it would stay at the
        // unrotated spot while the plate turns.
        let (x, y) = spin_screen(
            (node.1, node.2),
            (stage_w.get(), stage_h.get()),
            (0.0, 0.0),
            t,
            theta.get(),
        );
        view! {
            <p
                data-testid="graph-tooltip"
                style=format!("left:{}px; top:{}px", x + 12.0, y + 12.0)
            >
                {text}
            </p>
        }
        .into_any()
    };

    let detail_view = move || {
        if matches!(detail.get(), DetailState::Idle) {
            return ().into_any();
        }
        let body = match detail.get() {
            DetailState::Idle => ().into_any(),
            DetailState::Loading => view! {
                <p data-testid="graph-detail-loading">"Loading"</p>
            }
            .into_any(),
            DetailState::Failed => view! {
                <p data-testid="graph-detail-error">"The memory could not be loaded."</p>
            }
            .into_any(),
            DetailState::Removed => view! {
                <p data-testid="graph-detail-removed">"This memory no longer exists."</p>
            }
            .into_any(),
            DetailState::Ready(body) => {
                let header = map.with_untracked(|payload| {
                    let Some(payload) = payload else {
                        return (
                            "(unknown project)".to_string(),
                            "(unknown type)".to_string(),
                            0,
                            false,
                        );
                    };
                    let index = selected.get_untracked().unwrap_or(usize::MAX);
                    match payload.nodes.get(index) {
                        Some(node) => {
                            let label = payload
                                .projects
                                .get(node.3)
                                .map_or_else(|| "(no project)".to_string(), |p| p.label.clone());
                            let kind = payload
                                .types
                                .get(node.4)
                                .cloned()
                                .unwrap_or_else(|| node.4.to_string());
                            (label, kind, node.6, node.5 != 0)
                        }
                        None => (
                            "(unknown project)".to_string(),
                            "(unknown type)".to_string(),
                            0,
                            false,
                        ),
                    }
                });
                let href = match body.tags.first() {
                    Some(tag) => format!("/project-memories?tags={}", paths::encode_component(tag)),
                    None => "/project-memories".to_string(),
                };
                let tags = body.tags.clone();
                view! {
                    <>
                        <h3>{header.0.clone()}</h3>
                        <p>{format!("{} · {} links", header.1, header.2)}{header.3.then_some(" · pinned")}</p>
                        <p>{body.content.clone()}</p>
                        <ul>
                            {tags.into_iter().map(|tag| view! { <li>{tag}</li> }).collect_view()}
                        </ul>
                        <a href=href>"Open in Explorer"</a>
                    </>
                }
                .into_any()
            }
        };
        view! { <div data-testid="graph-detail">{body}</div> }.into_any()
    };

    view! {
        <section class="graph-panel" data-testid="graph-panel" style="--app-bg: var(--bg)">
            <h2>"Graph"</h2>
            {filter_row}
            <p
                data-testid="graph-status"
                data-node-count=move || node_count().to_string()
                data-edge-count=move || edge_count().to_string()
                data-visible-count=move || visible_count().to_string()
                data-scale=scale
                data-theta=move || format!("{}", theta.get())
                data-tx=offset_x
                data-ty=offset_y
                data-dpr=dpr
                data-stage-w=move || stage_width().to_string()
                data-stage-h=move || stage_height().to_string()
                data-rebuilds=move || rebuilds.get().to_string()
                data-raster-px=move || raster_px().to_string()
                data-strip-px=move || strip_px().to_string()
                data-mem-mb=mem_mb
                data-rebuild-ms=move || rebuild_ms.get().to_string()
                data-draws=draws
                data-base-dpr=base_dpr
                data-overlay-dpr=overlay_dpr
                data-margin-x=margin_x
                data-margin-y=margin_y
                data-drawer-open=move || drawer_open.get().to_string()
            >
                {move || match (load_error.get(), map.get()) {
                    (true, _) => "The graph could not be loaded.".to_string(),
                    (false, None) => "Loading".to_string(),
                    (false, Some(payload)) => format!(
                        "{} memories · {} edges",
                        payload.nodes.len(),
                        payload.edges.len() / 2
                    ),
                }}
            </p>
            {move || load_error.get().then(|| view! {
                <p class="state-error" data-testid="graph-error">"The graph could not be loaded."</p>
            })}
            {move || {
                let empty = map.with(|payload| {
                    payload
                        .as_ref()
                        .is_some_and(|payload| payload.nodes.is_empty())
                });
                empty.then(|| view! {
                    <p data-testid="graph-empty">"No memories have been captured yet."</p>
                })
            }}
            <div
                class="graph-stage"
                data-testid="graph-stage"
                tabindex="-1"
                node_ref=stage_ref
                on:pointerdown=on_down
                on:pointermove=on_move
                on:pointerup=on_up
                on:pointerleave=on_leave
                on:wheel=on_wheel
            >
                <div class="graph-move" data-testid="graph-move" node_ref=move_ref>
                    <canvas data-testid="graph-canvas" node_ref=base_ref></canvas>
                    <canvas data-testid="graph-overlay" node_ref=overlay_ref></canvas>
                </div>
                {tooltip}
            </div>
            <OverlayDrawer
                open=(Signal::from(drawer_open), set_drawer_open)
                close_on_esc=true
                position=Signal::derive(|| DrawerPosition::Bottom)
                size=Signal::derive(|| DrawerSize::Small)
                modal_type=DrawerModalType::NonModal
            >
                <div
                    class="graph-drawer"
                    data-testid="graph-drawer"
                    node_ref=drawer_ref
                    tabindex="-1"
                    on:keydown=move |event: leptos::ev::KeyboardEvent| {
                        if let Some(element) = drawer_ref.get_untracked() {
                            trap_tab(&event, &element);
                        }
                    }
                >
                    <DrawerHeader>
                        <DrawerHeaderTitle>
                            "Memory details"
                            <DrawerHeaderTitleAction slot>
                                <Button
                                    appearance=ButtonAppearance::Subtle
                                    attr:data-testid="graph-drawer-close"
                                    on_click=move |_| set_drawer_open.set(false)
                                >
                                    "Close"
                                </Button>
                            </DrawerHeaderTitleAction>
                        </DrawerHeaderTitle>
                    </DrawerHeader>
                    {detail_view}
                </div>
            </OverlayDrawer>
        </section>
    }
}

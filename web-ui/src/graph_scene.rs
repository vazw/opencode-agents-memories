//! The pure flat graph scene the graph renders through.
//!
//! Every memory is mapped once onto a unit disc, profile-rooted: the owner's
//! profile sits at the exact centre, the project roots occupy a ring at `R_P`,
//! and each project's memories live in that project's count-fair angular sector
//! of the annulus `[R_IN, R_OUT]`. Pan and zoom are a screen-space affine, and
//! this scene paints the same `Frame` the pick reads. None of this touches the
//! DOM: the maths is pinned by hand constants.
//!
//! Conventions are frozen: screen y is `h/2 − …`, and a mark's radius is
//! `base.min(CAP · scale)`.

use std::f32::consts::{PI, TAU};

use web_sys::CanvasRenderingContext2d;

use crate::graph::{GraphMap, Layer, clamp_scale, keeps_node};

/// The disc radius as a fraction of the stage's short side.
pub const MOUNT_FRAC: f32 = 0.42;
/// The pick radius, CSS px.
pub const PICK_RADIUS: f32 = 8.0;
/// The travel past which a press becomes a drag, CSS px. Strictly greater; kept
/// below `PICK_RADIUS` so a click still releases inside the disc it started on.
pub const DRAG_THRESHOLD: f32 = 6.0;

/// Whether a pointer delta has crossed the drag threshold on either axis. Strict
/// `>`: exactly `DRAG_THRESHOLD` is still a click; a non-finite delta is not a drag.
pub fn drag_exceeded(dx: f32, dy: f32) -> bool {
    dx.abs() > DRAG_THRESHOLD || dy.abs() > DRAG_THRESHOLD
}
/// The accent ring's gap above the drawn fill radius, CSS px.
pub const RING_GAP: f32 = 1.5;
/// Equal-count bands per project sector.
pub const BANDS: usize = 8;

/// The project ring radius, unit disc.
pub const R_P: f32 = 0.16;
/// The memory annulus inner edge, unit disc.
pub const R_IN: f32 = 0.24;
/// The disc edge, unit disc.
pub const R_OUT: f32 = 1.0;
/// The annulus mid-radius the minimum wedge is derived from.
pub const R_MID: f32 = (R_IN + R_OUT) / 2.0;
/// The mark-radius cap, CSS px, at scale 1.
pub const CAP: f32 = 2.5;
/// The reference stage height the minimum wedge is sized from.
pub const REF_MOUNT: f32 = MOUNT_FRAC * 896.0;
/// The minimum sector width: one pick disc at the annulus mid-radius, on the
/// reference stage. `2 * atan(PICK_RADIUS / (R_MID * REF_MOUNT)) = 0.06855 rad`.
pub const MIN_WEDGE: f32 = 0.068_55;
/// The profile mark radius at scale 1, CSS px.
pub const PROFILE_R: f32 = 9.0;
/// The project mark radius at scale 1, CSS px.
pub const PROJECT_R: f32 = 5.5;

/// Unselected memory-to-memory intra-project edge alpha.
pub const INTRA_ALPHA: f32 = 0.06;
/// Unselected memory-to-memory cross-project edge alpha.
pub const CROSS_ALPHA: f32 = 0.04;
/// The selected node's own incident edges alpha.
pub const FOCUS_ALPHA: f32 = 0.25;
/// The tag layer's single edge alpha.
pub const TAG_ALPHA: f32 = 0.08;
/// The profile->project and project->memory hierarchy edge alpha.
pub const HIER_ALPHA: f32 = 0.10;

/// One node on the unit disc, by index, before the view transform.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FlatPoint {
    pub u: f32,
    pub v: f32,
}

/// The whole map on the unit disc, one point per node, by node index. `roots[0]`
/// is the profile at the centre; `roots[1 + p]` is project `p`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlatMap {
    pub points: Vec<FlatPoint>,
    pub roots: Vec<FlatPoint>,
    /// Per project `p`, its sector `(a0, a1)` in radians, partitioning `[-PI, PI)`.
    pub sectors: Vec<(f32, f32)>,
}

impl FlatMap {
    /// Map every node once. The coordinate median is the centre; each project's
    /// members are ranked by distance and placed in that project's sector by an
    /// area-uniform radius and an 8-band angular pass.
    pub fn new(map: &GraphMap) -> Self {
        let n = map.nodes.len();
        if n == 0 {
            return Self::default();
        }
        let mut xs: Vec<f32> = map.nodes.iter().map(|node| node.1).collect();
        let mut ys: Vec<f32> = map.nodes.iter().map(|node| node.2).collect();
        xs.sort_by(|a, b| a.total_cmp(b));
        ys.sort_by(|a, b| a.total_cmp(b));
        let (cx, cy) = (xs[n / 2], ys[n / 2]);

        let max_project = map.nodes.iter().map(|node| node.3).max().unwrap_or(0);
        let p_count = map.projects.len().max(max_project + 1).max(1);

        // The profile at the centre, then project `p` at `theta_p`, equal spacing.
        let mut roots = Vec::with_capacity(p_count + 1);
        roots.push(FlatPoint { u: 0.0, v: 0.0 });
        for p in 0..p_count {
            let theta = -PI + TAU * (p as f32 + 0.5) / p_count as f32;
            let (sin, cos) = theta.sin_cos();
            roots.push(FlatPoint {
                u: R_P * cos,
                v: R_P * sin,
            });
        }

        // Clamp an out-of-range project index before it can index a sector.
        let proj: Vec<usize> = map
            .nodes
            .iter()
            .map(|node| node.3.min(p_count - 1))
            .collect();
        let mut count = vec![0usize; p_count];
        for &p in &proj {
            count[p] += 1;
        }

        // Count-fair widths with the floor, then rescaled to exactly TAU.
        let raw: Vec<f32> = count
            .iter()
            .map(|&c| (TAU * c as f32 / n as f32).max(MIN_WEDGE))
            .collect();
        let sum: f32 = raw.iter().sum();
        let mut sectors = Vec::with_capacity(p_count);
        let mut start = -PI;
        for &width in &raw {
            let width = width * TAU / sum;
            sectors.push((start, start + width));
            start += width;
        }

        // Raw radius and angle, from the whole-payload median.
        let mut raw_r = vec![0f32; n];
        let mut angle = vec![0f32; n];
        for (index, node) in map.nodes.iter().enumerate() {
            let (dx, dy) = (node.1 - cx, node.2 - cy);
            let d = dx.hypot(dy);
            raw_r[index] = if d.is_finite() { d } else { 0.0 };
            angle[index] = if d.is_finite() { dy.atan2(dx) } else { 0.0 };
        }

        let mut final_r = vec![0f32; n];
        for (p, &(a0, a1)) in sectors.iter().enumerate() {
            let mut members: Vec<usize> = (0..n).filter(|&index| proj[index] == p).collect();
            let m = members.len();
            if m == 0 {
                continue;
            }
            members.sort_by(|&a, &b| raw_r[a].total_cmp(&raw_r[b]).then(a.cmp(&b)));

            let mut bands: Vec<Vec<usize>> = vec![Vec::new(); BANDS];
            for (rank, &index) in members.iter().enumerate() {
                let band = ((rank * BANDS) / m).min(BANDS - 1);
                bands[band].push(index);
                let t = (rank as f32 + 0.5) / m as f32;
                final_r[index] = (R_IN * R_IN + t * (R_OUT * R_OUT - R_IN * R_IN)).sqrt();
            }

            for band in &bands {
                let m_b = band.len();
                if m_b == 0 {
                    continue;
                }
                let mut sorted = band.clone();
                sorted.sort_by(|&a, &b| {
                    angle[a]
                        .total_cmp(&angle[b])
                        .then(raw_r[a].total_cmp(&raw_r[b]))
                        .then(a.cmp(&b))
                });
                for (k, &index) in sorted.iter().enumerate() {
                    angle[index] = a0 + (a1 - a0) * (k as f32 + 0.5) / m_b as f32;
                }
            }
        }

        let points = (0..n)
            .map(|index| {
                let (sin, cos) = angle[index].sin_cos();
                FlatPoint {
                    u: final_r[index] * cos,
                    v: final_r[index] * sin,
                }
            })
            .collect();

        Self {
            points,
            roots,
            sectors,
        }
    }
}

/// The screen-space affine plus the stage box it draws into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub mount: f32,
    pub scale: f32,
    pub tx: f32,
    pub ty: f32,
    pub w: f32,
    pub h: f32,
    pub dpr: f32,
}

impl View {
    /// The disc radius for a stage: `MOUNT_FRAC · min(w, h)`, or 0 for an
    /// unusable box so nothing is drawn against a zero.
    pub fn mount_for(w: f32, h: f32) -> f32 {
        if w <= 1.0 || h <= 1.0 {
            return 0.0;
        }
        MOUNT_FRAC * w.min(h)
    }
}

/// The ring a node carries into the draw. `Hovered` is no longer produced by the
/// graph: the hover ring is painted by `draw_hover_ring`, not baked into the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Normal,
    Hovered,
    Selected,
    Knn,
    Pinned,
}

/// One node in the painted buffer, CSS px, index-ascending order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeVertex {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub index: u32,
    pub mark: Mark,
}

/// One edge's two projected endpoints, CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeVertex {
    pub ax: f32,
    pub ay: f32,
    pub bx: f32,
    pub by: f32,
}

/// One root mark, CSS px. `root` is `0` for the profile, `1 + p` for project `p`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RootVertex {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub root: u32,
}

/// One painted frame. The drawer and the pick are both thin reads over this.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// CSS px, index-ascending paint order. Memory marks only.
    pub nodes: Vec<NodeVertex>,
    /// Unselected intra-project kNN edges (or the whole tag layer).
    pub edges: Vec<EdgeVertex>,
    /// Unselected cross-project kNN edges.
    pub cross_edges: Vec<EdgeVertex>,
    /// The selected node's own incident kNN edges.
    pub focus_edges: Vec<EdgeVertex>,
    /// The profile->project and project->memory hierarchy edges.
    pub hier_edges: Vec<EdgeVertex>,
    /// The alpha the `edges` buffer is drawn at.
    pub main_alpha: f32,
    /// The profile then project root marks.
    pub roots: Vec<RootVertex>,
    /// The device-px backing store size.
    pub w: u32,
    pub h: u32,
    /// Device px per CSS px.
    pub dpr: f32,
    accepted: Vec<bool>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            cross_edges: Vec::new(),
            focus_edges: Vec::new(),
            hier_edges: Vec::new(),
            main_alpha: INTRA_ALPHA,
            roots: Vec::new(),
            w: 0,
            h: 0,
            dpr: 1.0,
            accepted: Vec::new(),
        }
    }
}

impl Frame {
    /// Rebuild this frame from the map and view. Every buffer is reused;
    /// `nodes` is index-ascending, so the later entry of a drawn tie is the
    /// mark painted on top.
    pub fn build(
        &mut self,
        map: &GraphMap,
        flat: &FlatMap,
        view: &View,
        filter: Option<usize>,
        layer: Layer,
        mark_of: impl Fn(u32) -> Mark,
    ) {
        self.nodes.clear();
        self.edges.clear();
        self.cross_edges.clear();
        self.focus_edges.clear();
        self.hier_edges.clear();
        self.roots.clear();
        self.accepted.clear();
        self.accepted.resize(map.nodes.len(), false);

        for index in 0..map.nodes.len() {
            if !keeps_node(map, filter, index) {
                continue;
            }
            let Some((x, y)) = project(flat, view, index) else {
                continue;
            };
            let degree = map.nodes[index].6 as f32;
            let base = 2.0 + degree.sqrt().min(6.0);
            let r = base.min(CAP * view.scale);
            if !r.is_finite() {
                continue;
            }
            self.accepted[index] = true;
            self.nodes.push(NodeVertex {
                x,
                y,
                r,
                index: index as u32,
                mark: mark_of(index as u32),
            });
        }

        // The single selection source: derive the focus before the edge pass.
        let focus = self
            .nodes
            .iter()
            .find(|node| node.mark == Mark::Selected)
            .map(|node| node.index as usize);

        // The roots: the profile at the scaled profile radius, projects at the
        // scaled project radius. Both stop growing above scale 1.
        let root_scale = view.scale.min(1.0);
        for (root, point) in flat.roots.iter().enumerate() {
            let Some((x, y)) = project_unit(*point, view) else {
                continue;
            };
            let r = if root == 0 { PROFILE_R } else { PROJECT_R } * root_scale;
            if !r.is_finite() {
                continue;
            }
            self.roots.push(RootVertex {
                x,
                y,
                r,
                root: root as u32,
            });
        }

        let root_at = |root: usize| {
            self.roots
                .get(root)
                .map(|vertex| (vertex.x, vertex.y))
                .filter(|(x, y)| x.is_finite() && y.is_finite())
        };

        // Profile -> each project, then project -> each kept memory.
        if let Some((px, py)) = root_at(0) {
            for project in 0..flat.sectors.len() {
                if let Some((rx, ry)) = root_at(project + 1) {
                    self.hier_edges.push(EdgeVertex {
                        ax: px,
                        ay: py,
                        bx: rx,
                        by: ry,
                    });
                }
            }
        }
        let p_count = flat.sectors.len();
        for node in &self.nodes {
            let project = map.nodes[node.index as usize]
                .3
                .min(p_count.saturating_sub(1));
            if let Some((rx, ry)) = root_at(project + 1) {
                self.hier_edges.push(EdgeVertex {
                    ax: rx,
                    ay: ry,
                    bx: node.x,
                    by: node.y,
                });
            }
        }

        match layer {
            Layer::Knn => {
                self.main_alpha = INTRA_ALPHA;
                for pair in map.edges.as_chunks::<2>().0 {
                    let (a, b) = (pair[0] as usize, pair[1] as usize);
                    // The payload repeats every pair both ways: keep `a < b`.
                    if a >= b || a >= self.accepted.len() || b >= self.accepted.len() {
                        continue;
                    }
                    if !self.accepted[a] || !self.accepted[b] {
                        continue;
                    }
                    let (Some(pa), Some(pb)) = (project(flat, view, a), project(flat, view, b))
                    else {
                        continue;
                    };
                    let edge = EdgeVertex {
                        ax: pa.0,
                        ay: pa.1,
                        bx: pb.0,
                        by: pb.1,
                    };
                    if focus == Some(a) || focus == Some(b) {
                        self.focus_edges.push(edge);
                    } else if map.nodes[a].3 == map.nodes[b].3 {
                        self.edges.push(edge);
                    } else {
                        self.cross_edges.push(edge);
                    }
                }
            }
            Layer::Tags => {
                self.main_alpha = TAG_ALPHA;
                for pair in map.tag_edges.as_chunks::<2>().0 {
                    let (a, b) = (pair[0] as usize, pair[1] as usize);
                    if a >= self.accepted.len() || b >= self.accepted.len() {
                        continue;
                    }
                    if !self.accepted[a] || !self.accepted[b] {
                        continue;
                    }
                    let (Some(pa), Some(pb)) = (project(flat, view, a), project(flat, view, b))
                    else {
                        continue;
                    };
                    self.edges.push(EdgeVertex {
                        ax: pa.0,
                        ay: pa.1,
                        bx: pb.0,
                        by: pb.1,
                    });
                }
            }
        }

        self.w = (view.w * view.dpr).round() as u32;
        self.h = (view.h * view.dpr).round() as u32;
        self.dpr = view.dpr;
    }
}

/// The accent ring's radius for a fill radius `r`.
pub fn ring_radius(r: f32) -> f32 {
    r * 0.9 + RING_GAP
}

/// The hover ring's geometry for node `index`: its centre and the accent ring
/// radius. `None` when the node is not in the frame (filtered out, or absent).
pub fn hover_ring(frame: &Frame, index: u32) -> Option<(f32, f32, f32)> {
    frame
        .nodes
        .iter()
        .find(|node| node.index == index)
        .map(|node| (node.x, node.y, ring_radius(node.r)))
}

fn project_unit(point: FlatPoint, view: &View) -> Option<(f32, f32)> {
    if !(point.u.is_finite() && point.v.is_finite()) {
        return None;
    }
    let bx = view.w / 2.0 + view.mount * point.u;
    let by = view.h / 2.0 - view.mount * point.v;
    let sx = view.scale * bx + view.tx;
    let sy = view.scale * by + view.ty;
    if !sx.is_finite() || !sy.is_finite() {
        return None;
    }
    Some((sx, sy))
}

/// Project node `index` to stage-local CSS px, or `None` if it is missing or
/// non-finite.
pub fn project(flat: &FlatMap, view: &View, index: usize) -> Option<(f32, f32)> {
    project_unit(*flat.points.get(index)?, view)
}

/// Project root `root` (`0` = profile) to stage-local CSS px.
pub fn project_root(flat: &FlatMap, view: &View, root: usize) -> Option<(f32, f32)> {
    project_unit(*flat.roots.get(root)?, view)
}

/// The label the profile root carries: the display name, else the user name,
/// else `"You"`. Both names must be present and non-blank.
pub fn label_for(exists: bool, display: Option<&str>, user: Option<&str>) -> String {
    if exists {
        if let Some(display) = display.filter(|value| !value.trim().is_empty()) {
            return display.to_string();
        }
        if let Some(user) = user.filter(|value| !value.trim().is_empty()) {
            return user.to_string();
        }
    }
    "You".to_string()
}

/// The nearest drawn node within `radius` of `(x, y)`. A screen-distance tie
/// goes to the later buffer entry — the mark painted on top.
pub fn pick_frame(frame: &Frame, x: f32, y: f32, radius: f32) -> Option<u32> {
    let radius = radius.max(0.0);
    let mut best: Option<(u32, f32)> = None;
    for node in &frame.nodes {
        let distance = ((node.x - x).powi(2) + (node.y - y).powi(2)).sqrt();
        if distance > radius {
            continue;
        }
        if best.is_none_or(|(_, seen)| distance <= seen) {
            best = Some((node.index, distance));
        }
    }
    best.map(|(index, _)| index)
}

/// The nearest root within `radius` of `(x, y)`, the same tie-to-later rule. A
/// root is at least as reachable as its own scaled mark radius.
pub fn pick_root(frame: &Frame, x: f32, y: f32, radius: f32) -> Option<u32> {
    let radius = radius.max(0.0);
    let mut best: Option<(u32, f32)> = None;
    for root in &frame.roots {
        let distance = ((root.x - x).powi(2) + (root.y - y).powi(2)).sqrt();
        if distance > radius.max(root.r) {
            continue;
        }
        if best.is_none_or(|(_, seen)| distance <= seen) {
            best = Some((root.root, distance));
        }
    }
    best.map(|(root, _)| root)
}

/// A single-valued pick: a memory mark first, then a root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Node(u32),
    Root(u32),
}

/// The one pick both hover and click read: memories first (strict `<`, tie to
/// the later entry), then roots.
pub fn hit_test(frame: &Frame, x: f32, y: f32) -> Option<Hit> {
    if let Some(index) = pick_frame(frame, x, y, PICK_RADIUS) {
        return Some(Hit::Node(index));
    }
    pick_root(frame, x, y, PICK_RADIUS).map(Hit::Root)
}

/// What the pointer is over: at most one node or one root. The slots are
/// distinct so a root index can never masquerade as a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HoverState {
    pub node: Option<u32>,
    pub root: Option<u32>,
}

/// Map a pick to the hover slots: `Hit::Node` fills only `node`, `Hit::Root`
/// only `root`, `None` neither.
pub fn hover_for(hit: Option<Hit>) -> HoverState {
    match hit {
        Some(Hit::Node(index)) => HoverState {
            node: Some(index),
            root: None,
        },
        Some(Hit::Root(root)) => HoverState {
            node: None,
            root: Some(root),
        },
        None => HoverState::default(),
    }
}

/// Drop the two memory-edge layers for a drag paint. The hierarchy, focus,
/// marks and roots are kept; a hover never calls this. Recomputed every frame,
/// never stored on the `Frame` across a non-dragging paint.
pub fn suppress_for_interaction(frame: &mut Frame) {
    frame.edges.clear();
    frame.cross_edges.clear();
}

/// The tooltip text for a root under the cursor: the profile label at root 0,
/// `labels[root - 1]` for a project root, `None` for an out-of-range root.
pub fn root_hover_text(root: usize, profile: &str, labels: &[String]) -> Option<String> {
    if root == 0 {
        Some(profile.to_string())
    } else {
        labels.get(root - 1).cloned()
    }
}

/// Zoom by `factor`, keeping the screen point under `at` fixed. `scale` is
/// clamped, so the ratio stays finite and non-zero.
pub fn zoom_about(view: View, at: (f32, f32), factor: f32) -> View {
    let scale = clamp_scale(view.scale * factor);
    let ratio = if view.scale != 0.0 {
        scale / view.scale
    } else {
        1.0
    };
    View {
        scale,
        tx: view.tx + (at.0 - view.tx) * (1.0 - ratio),
        ty: view.ty + (at.1 - view.ty) * (1.0 - ratio),
        ..view
    }
}

/// The factor one +/- button press applies.
pub const ZOOM_STEP: f32 = 1.25;

/// One button press: zoom by `factor` about the stage centre, so the press
/// never depends on where the pointer is.
pub fn zoom_button(view: View, factor: f32) -> View {
    zoom_about(view, (view.w / 2.0, view.h / 2.0), factor)
}

/// One rebuild+paint per animation frame. `offer` stores the latest absolute
/// target and `offer_hover` the latest hover; each reports whether this call
/// scheduled a frame. `take` drains the pan target and always clears
/// `scheduled`; `take_hover` drains only its own slot. A pan target is never
/// stored in the hover slot, so a hover-only burst moves nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaintGate {
    pending: Option<(f32, f32)>,
    pending_hover: Option<HoverState>,
    scheduled: bool,
}

impl PaintGate {
    /// Store the latest target. Returns `true` only on the not-scheduled ->
    /// scheduled edge, so a burst of moves schedules exactly one frame.
    pub fn offer(&mut self, tx: f32, ty: f32) -> bool {
        self.pending = Some((tx, ty));
        let schedule = !self.scheduled;
        self.scheduled = true;
        schedule
    }

    /// Store the latest hover. Returns `true` only on the not-scheduled ->
    /// scheduled edge, so a sweep of moves schedules at most one frame.
    pub fn offer_hover(&mut self, hover: HoverState) -> bool {
        self.pending_hover = Some(hover);
        let schedule = !self.scheduled;
        self.scheduled = true;
        schedule
    }

    /// Drain the latest target and clear `scheduled`. Empty after a synchronous
    /// flush, so the trailing callback writes nothing.
    pub fn take(&mut self) -> Option<(f32, f32)> {
        self.scheduled = false;
        self.pending.take()
    }

    /// Drain the latest hover offer. Clears only its own slot; `scheduled` is
    /// cleared by `take` alone.
    pub fn take_hover(&mut self) -> Option<HoverState> {
        self.pending_hover.take()
    }
}

/// A stroke is one device pixel at any device ratio: the context transform is
/// `(dpr,0,0,dpr,0,0)`, so a CSS-px width of `1/dpr` is 1 device px. A
/// non-positive ratio falls back to 1.0 (the same guard `draw_canvas2d` uses).
pub fn edge_line_width(dpr: f64) -> f64 {
    if dpr > 0.0 { 1.0 / dpr } else { 1.0 }
}

/// Paint a frame on a Canvas2D context: the four edge classes in draw order,
/// then the memory marks, then the project roots and the profile, then the
/// accent rings.
pub fn draw_canvas2d(ctx: &CanvasRenderingContext2d, frame: &Frame, fill: &str, accent: &str) {
    let dpr = if frame.dpr > 0.0 { frame.dpr } else { 1.0 } as f64;
    let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
    ctx.clear_rect(0.0, 0.0, frame.w as f64 / dpr, frame.h as f64 / dpr);

    let stroke = |alpha: f32, edges: &[EdgeVertex]| {
        if edges.is_empty() {
            return;
        }
        ctx.set_global_alpha(alpha as f64);
        ctx.set_line_width(edge_line_width(dpr));
        ctx.set_stroke_style_str(fill);
        ctx.begin_path();
        for edge in edges {
            ctx.move_to(edge.ax as f64, edge.ay as f64);
            ctx.line_to(edge.bx as f64, edge.by as f64);
        }
        ctx.stroke();
    };
    stroke(frame.main_alpha, &frame.edges);
    stroke(CROSS_ALPHA, &frame.cross_edges);
    stroke(FOCUS_ALPHA, &frame.focus_edges);
    stroke(HIER_ALPHA, &frame.hier_edges);

    ctx.set_global_alpha(1.0);
    for node in &frame.nodes {
        ctx.set_fill_style_str(fill);
        ctx.begin_path();
        let _ = ctx.arc(
            node.x as f64,
            node.y as f64,
            (node.r * 0.9) as f64,
            0.0,
            std::f64::consts::TAU,
        );
        ctx.fill();
        if node.mark != Mark::Normal {
            ctx.set_stroke_style_str(accent);
            ctx.set_line_width(1.5);
            ctx.begin_path();
            let _ = ctx.arc(
                node.x as f64,
                node.y as f64,
                ring_radius(node.r) as f64,
                0.0,
                std::f64::consts::TAU,
            );
            ctx.stroke();
        }
    }

    // Projects first, the profile last so it sits on top of the ring.
    for root in frame.roots.iter().filter(|root| root.root != 0) {
        ctx.set_fill_style_str(fill);
        ctx.begin_path();
        let _ = ctx.arc(
            root.x as f64,
            root.y as f64,
            root.r as f64,
            0.0,
            std::f64::consts::TAU,
        );
        ctx.fill();
    }
    for root in frame.roots.iter().filter(|root| root.root == 0) {
        ctx.set_fill_style_str(fill);
        ctx.begin_path();
        let _ = ctx.arc(
            root.x as f64,
            root.y as f64,
            root.r as f64,
            0.0,
            std::f64::consts::TAU,
        );
        ctx.fill();
    }

    let _ = ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
}

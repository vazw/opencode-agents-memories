//! The pure flat graph scene the graph renders through.
//!
//! Every memory is mapped once onto a unit disc: the layout's coordinate median
//! at the centre, each node's radius normalised by the farthest node, then each
//! radial band's angles rank-normalised so no radius is bald. Pan and zoom are a
//! screen-space affine, and this scene paints the same `Frame` the pick reads.
//! None of this touches the DOM: the maths is pinned by hand constants.
//!
//! Conventions are frozen: screen y is `h/2 − …`, and a mark's radius is
//! `2 + min(sqrt(degree), 6)`.

use std::f32::consts::{PI, TAU};

use web_sys::CanvasRenderingContext2d;

use crate::graph::{GraphMap, Layer, clamp_scale, keeps_node};

/// The disc radius as a fraction of the stage's short side.
pub const MOUNT_FRAC: f32 = 0.42;
/// The pick radius, CSS px.
pub const PICK_RADIUS: f32 = 8.0;
/// The accent ring's gap above the drawn fill radius, CSS px.
pub const RING_GAP: f32 = 1.5;
/// Equal-count radial bands.
pub const BANDS: usize = 8;
/// A band smaller than this cannot fill every sector, so it keeps its angles.
pub const BAND_MIN: usize = 144;

/// One node on the unit disc, by index, before the view transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlatPoint {
    pub u: f32,
    pub v: f32,
}

/// The whole map on the unit disc, one point per node, by node index.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatMap {
    pub points: Vec<FlatPoint>,
}

impl FlatMap {
    /// Map every node once: the coordinate median at the centre, `r` normalised
    /// by the farthest node, then the equal-count band pass replaces each
    /// sufficiently populated band's angles with its rank's uniform angle.
    pub fn new(map: &GraphMap) -> Self {
        let n = map.nodes.len();
        if n == 0 {
            return Self { points: Vec::new() };
        }
        let mut xs: Vec<f32> = map.nodes.iter().map(|node| node.1).collect();
        let mut ys: Vec<f32> = map.nodes.iter().map(|node| node.2).collect();
        xs.sort_by(|a, b| a.total_cmp(b));
        ys.sort_by(|a, b| a.total_cmp(b));
        let (cx, cy) = (xs[n / 2], ys[n / 2]);
        let mut rmax = 0.0f32;
        for node in &map.nodes {
            let d = (node.1 - cx).hypot(node.2 - cy);
            if d.is_finite() {
                rmax = rmax.max(d);
            }
        }

        let mut radius = Vec::with_capacity(n);
        let mut angle = Vec::with_capacity(n);
        for node in &map.nodes {
            let (dx, dy) = (node.1 - cx, node.2 - cy);
            let d = dx.hypot(dy);
            radius.push(if !d.is_finite() || d < 1e-6 || rmax < 1e-6 {
                0.0
            } else {
                d / rmax
            });
            angle.push(if d.is_finite() { dy.atan2(dx) } else { 0.0 });
        }

        // Equal-count bands: rank by (r, index), then split. Bound by both, so
        // there is no comparator hole.
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| radius[a].total_cmp(&radius[b]).then(a.cmp(&b)));
        let mut bands: Vec<Vec<usize>> = vec![Vec::new(); BANDS];
        for (rank, &index) in order.iter().enumerate() {
            let band = ((rank * BANDS) / n).min(BANDS - 1);
            bands[band].push(index);
        }

        // Per band, sort by (raw angle, r, index) and hand out uniform angles.
        for band in &bands {
            let m = band.len();
            if m < BAND_MIN {
                continue;
            }
            let mut sorted = band.clone();
            sorted.sort_by(|&a, &b| {
                angle[a]
                    .total_cmp(&angle[b])
                    .then(radius[a].total_cmp(&radius[b]))
                    .then(a.cmp(&b))
            });
            for (k, &index) in sorted.iter().enumerate() {
                angle[index] = -PI + TAU * (k as f32 + 0.5) / m as f32;
            }
        }

        let points = (0..n)
            .map(|index| {
                let rho = radius[index];
                let (sin, cos) = angle[index].sin_cos();
                FlatPoint {
                    u: rho * cos,
                    v: rho * sin,
                }
            })
            .collect();
        Self { points }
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

/// The ring a node carries into the draw.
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

/// One painted frame. The drawer and the pick are both thin reads over this.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// CSS px, index-ascending paint order.
    pub nodes: Vec<NodeVertex>,
    /// CSS px endpoints.
    pub edges: Vec<EdgeVertex>,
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
            w: 0,
            h: 0,
            dpr: 1.0,
            accepted: Vec::new(),
        }
    }
}

impl Frame {
    /// Rebuild this frame from the map and view. The node and edge buffers are
    /// reused; `nodes` is index-ascending, so the later entry of a drawn tie is
    /// the mark painted on top.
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
            let r = 2.0 + degree.sqrt().min(6.0);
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

        let edges = match layer {
            Layer::Knn => map.edges.as_slice(),
            Layer::Tags => map.tag_edges.as_slice(),
        };
        for pair in edges.as_chunks::<2>().0 {
            let (a, b) = (pair[0] as usize, pair[1] as usize);
            if a >= self.accepted.len() || b >= self.accepted.len() {
                continue;
            }
            if !self.accepted[a] || !self.accepted[b] {
                continue;
            }
            let (Some(pa), Some(pb)) = (project(flat, view, a), project(flat, view, b)) else {
                continue;
            };
            self.edges.push(EdgeVertex {
                ax: pa.0,
                ay: pa.1,
                bx: pb.0,
                by: pb.1,
            });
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

/// Project node `index` to stage-local CSS px, or `None` if it is missing or
/// non-finite.
pub fn project(flat: &FlatMap, view: &View, index: usize) -> Option<(f32, f32)> {
    let point = flat.points.get(index)?;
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

/// Paint a frame on a Canvas2D context. Edges first at 8% alpha; then the
/// index-ascending nodes; a marked node also gets the accent ring.
pub fn draw_canvas2d(ctx: &CanvasRenderingContext2d, frame: &Frame, fill: &str, accent: &str) {
    let dpr = if frame.dpr > 0.0 { frame.dpr } else { 1.0 } as f64;
    let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
    ctx.clear_rect(0.0, 0.0, frame.w as f64 / dpr, frame.h as f64 / dpr);

    ctx.set_global_alpha(0.08);
    ctx.set_line_width(1.0);
    ctx.set_stroke_style_str(fill);
    ctx.begin_path();
    for edge in &frame.edges {
        ctx.move_to(edge.ax as f64, edge.ay as f64);
        ctx.line_to(edge.bx as f64, edge.by as f64);
    }
    ctx.stroke();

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

    let _ = ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
}

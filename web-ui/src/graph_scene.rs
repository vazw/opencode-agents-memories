//! The pure sphere scene the graph renders through.
//!
//! Every memory is mapped once onto a unit sphere (Lambert azimuthal equal-area
//! about the layout's coordinate median, pre-rotated by the camera pitch),
//! projected each frame through a fixed pinhole camera, culled at
//! the horizon, painter-sorted far→near, and drawn by a Canvas2D adapter (and,
//! when the platform has one, a pass-through WebGL2 adapter) over this same
//! `Frame`. None of this touches the DOM: the maths is pinned by hand constants.
//!
//! Conventions are frozen: pitch subtracts (`y2 = y·cosP − z1·sinP`) and screen
//! y is `h/2 − …`. The camera sits at `z = CAMERA_DISTANCE` looking down −z, so
//! `perspective_k(z) = D/(D − z)`.

use std::f32::consts::{PI, TAU};

use web_sys::CanvasRenderingContext2d;

use crate::graph::{GraphMap, Layer, clamp_scale, keeps_node};

/// The camera's fixed pitch, 15 degrees, radians.
pub const PITCH: f32 = 0.261_799_4;
/// Yaw gain per CSS px of a plain drag: 0.125 degrees.
pub const YAW_PER_PX: f32 = 0.002_181_661_5;
/// Sphere radius as a fraction of the stage's short side.
pub const MOUNT_FRAC: f32 = 0.42;
/// Camera distance in sphere radii; the sphere radius is 1.
pub const CAMERA_DISTANCE: f32 = 4.0;
/// The self-occlusion boundary: `1 / CAMERA_DISTANCE`.
pub const HORIZON_Z: f32 = 0.25;
/// The alpha ramp band above the horizon.
pub const FADE_Z: f32 = 0.06;
/// The pick radius, CSS px.
pub const PICK_RADIUS: f32 = 8.0;
/// The accent ring's gap above the drawn fill radius, CSS px.
pub const RING_GAP: f32 = 1.5;

/// One point on the unit sphere, before any camera rotation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScenePoint {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// The whole map on the unit sphere, one point per node, by node index.
#[derive(Debug, Clone, PartialEq)]
pub struct SphereMap {
    pub points: Vec<ScenePoint>,
}

impl SphereMap {
    /// Map every node once: Lambert azimuthal equal-area about the layout's
    /// coordinate median, so the median node is the front pole; the pole is
    /// pre-rotated by `−PITCH` to face the camera at rest.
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
            rmax = rmax.max((node.1 - cx).hypot(node.2 - cy));
        }
        let (sin_p, cos_p) = PITCH.sin_cos();
        let mut points = Vec::with_capacity(n);
        for node in &map.nodes {
            let (dx, dy) = (node.1 - cx, node.2 - cy);
            let r = if rmax < 1e-6 {
                0.0
            } else {
                (dx.hypot(dy) / rmax).min(1.0)
            };
            let (sin_t, cos_t) = (2.0 * r.asin()).sin_cos();
            let (sin_a, cos_a) = dy.atan2(dx).sin_cos();
            let (qx, qy, qz) = (sin_t * cos_a, sin_t * sin_a, cos_t);
            points.push(ScenePoint {
                x: qx,
                y: qy * cos_p + qz * sin_p,
                z: -qy * sin_p + qz * cos_p,
            });
        }
        Self { points }
    }
}

/// The fixed pinhole camera plus the stage box it draws into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub mount: f32,
    pub zoom: f32,
    pub tx: f32,
    pub ty: f32,
    pub w: f32,
    pub h: f32,
    pub dpr: f32,
}

impl Camera {
    /// The sphere radius for a stage: `MOUNT_FRAC · min(w, h)`, or 0 for an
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

/// One node in the painted buffer, CSS px, far→near order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeVertex {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub alpha: f32,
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

/// One painted frame. Canvas2D and WebGL2 are both thin adapters over this.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// CSS px, far→near paint order.
    pub nodes: Vec<NodeVertex>,
    /// CSS px endpoints.
    pub edges: Vec<EdgeVertex>,
    /// The device-px backing store size.
    pub w: u32,
    pub h: u32,
    /// Device px per CSS px.
    pub dpr: f32,
    scratch: Vec<(f32, NodeVertex)>,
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
            scratch: Vec::new(),
            accepted: Vec::new(),
        }
    }
}

impl Frame {
    /// Rebuild this frame from the map and camera. The node and scratch buffers
    /// are reused; `nodes` is far→near with exact, stable depth order.
    pub fn build(
        &mut self,
        map: &GraphMap,
        scene: &SphereMap,
        camera: &Camera,
        filter: Option<usize>,
        layer: Layer,
        mark_of: impl Fn(u32) -> Mark,
    ) {
        self.nodes.clear();
        self.edges.clear();
        self.scratch.clear();
        self.accepted.clear();
        self.accepted.resize(map.nodes.len(), false);

        for i in 0..map.nodes.len() {
            if !keeps_node(map, filter, i) {
                continue;
            }
            let Some(point) = scene.points.get(i) else {
                continue;
            };
            let Some((x, y, z2)) = project_raw(point, camera) else {
                continue;
            };
            if z2 <= HORIZON_Z {
                continue;
            }
            let degree = map.nodes[i].6 as f32;
            let r = (2.0 + degree.sqrt().min(6.0)) * perspective_k(z2);
            if !x.is_finite() || !y.is_finite() || !r.is_finite() {
                continue;
            }
            let alpha = ((z2 - HORIZON_Z) / FADE_Z).clamp(0.0, 1.0);
            self.accepted[i] = true;
            self.scratch.push((
                z2,
                NodeVertex {
                    x,
                    y,
                    r,
                    alpha,
                    index: i as u32,
                    mark: mark_of(i as u32),
                },
            ));
        }

        // Exact, stable far→near. Equal z keeps insertion (index-ascending) order.
        self.scratch.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.nodes
            .extend(self.scratch.drain(..).map(|(_, vertex)| vertex));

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
            let (Some(pa), Some(pb)) = (project(scene, camera, a), project(scene, camera, b))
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

        self.w = (camera.w * camera.dpr).round() as u32;
        self.h = (camera.h * camera.dpr).round() as u32;
        self.dpr = camera.dpr;
    }
}

/// The perspective factor at depth `z`: `D / (D − z)`.
pub fn perspective_k(z: f32) -> f32 {
    CAMERA_DISTANCE / (CAMERA_DISTANCE - z)
}

/// The accent ring's radius for a fill radius `r`.
pub fn ring_radius(r: f32) -> f32 {
    r * 0.9 + RING_GAP
}

/// Project node `index` to stage-local CSS px, or `None` if it is at or behind
/// the horizon (or the point is missing / non-finite).
pub fn project(scene: &SphereMap, camera: &Camera, index: usize) -> Option<(f32, f32)> {
    let point = scene.points.get(index)?;
    let (x, y, z2) = project_raw(point, camera)?;
    if z2 <= HORIZON_Z {
        return None;
    }
    Some((x, y))
}

/// Project one scene point without the horizon cull. Returns the screen px and
/// the rotated depth.
fn project_raw(point: &ScenePoint, camera: &Camera) -> Option<(f32, f32, f32)> {
    let (sin_y, cos_y) = camera.yaw.sin_cos();
    let (sin_p, cos_p) = camera.pitch.sin_cos();
    let x1 = point.x * cos_y + point.z * sin_y;
    let z1 = -point.x * sin_y + point.z * cos_y;
    let y2 = point.y * cos_p - z1 * sin_p;
    let z2 = point.y * sin_p + z1 * cos_p;
    if !(x1.is_finite() && y2.is_finite() && z2.is_finite()) {
        return None;
    }
    let k = perspective_k(z2);
    let sx = camera.w / 2.0 + camera.zoom * camera.mount * x1 * k + camera.tx;
    let sy = camera.h / 2.0 - camera.zoom * camera.mount * y2 * k + camera.ty;
    if !sx.is_finite() || !sy.is_finite() {
        return None;
    }
    Some((sx, sy, z2))
}

/// Invert the projection: the front sphere point under a stage-local pixel.
pub fn unproject(camera: &Camera, x: f32, y: f32) -> Option<ScenePoint> {
    let denom = camera.zoom * camera.mount;
    if denom <= 0.0 {
        return None;
    }
    let big_x = (x - camera.w / 2.0 - camera.tx) / denom;
    let big_y = -(y - camera.h / 2.0 - camera.ty) / denom;
    let d = CAMERA_DISTANCE;
    let a = big_x * big_x + big_y * big_y;
    let disc = d.powi(4) - (a + d * d) * (d * d - 1.0);
    if disc < 0.0 {
        return None;
    }
    let s = (d * d - disc.sqrt()) / (a + d * d);
    if !s.is_finite() {
        return None;
    }
    let px = s * big_x;
    let py = s * big_y;
    let pz = d * (1.0 - s);

    let (sin_p, cos_p) = camera.pitch.sin_cos();
    let (sin_y, cos_y) = camera.yaw.sin_cos();
    let y1 = py * cos_p + pz * sin_p;
    let z1 = -py * sin_p + pz * cos_p;
    let x0 = px * cos_y - z1 * sin_y;
    let z0 = px * sin_y + z1 * cos_y;
    if !(x0.is_finite() && y1.is_finite() && z0.is_finite()) {
        return None;
    }
    Some(ScenePoint {
        x: x0,
        y: y1,
        z: z0,
    })
}

/// The nearest emitted node within `radius` of `(x, y)`. Painted order is
/// far→near, so a screen-distance tie goes to the later (nearer) entry.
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

/// Zoom by `factor`, keeping the sphere point under `at` fixed. If `at` is
/// outside the silhouette, zoom about the stage centre (today's behaviour).
pub fn zoom_about(camera: Camera, at: (f32, f32), factor: f32) -> Camera {
    let zoom = clamp_scale(camera.zoom * factor);
    if let Some(point) = unproject(&camera, at.0, at.1) {
        let anchored = Camera {
            zoom,
            tx: 0.0,
            ty: 0.0,
            ..camera
        };
        if let Some((sx, sy, _)) = project_raw(&point, &anchored) {
            return Camera {
                zoom,
                tx: at.0 - sx,
                ty: at.1 - sy,
                ..camera
            };
        }
    }
    let ratio = if camera.zoom != 0.0 {
        zoom / camera.zoom
    } else {
        1.0
    };
    Camera {
        zoom,
        tx: camera.tx * ratio,
        ty: camera.ty * ratio,
        ..camera
    }
}

/// Paint a frame on a Canvas2D context. Edges first at 8% alpha; then the
/// far→near nodes; a marked node also gets the accent ring.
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

    for node in &frame.nodes {
        ctx.set_global_alpha(node.alpha as f64);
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
            ctx.set_global_alpha(1.0);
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

    ctx.set_global_alpha(1.0);
    let _ = ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
}

/// Wrap an angle into `[-π, π)`; `+π` maps to `−π`.
pub(crate) fn wrap_pi(angle: f32) -> f32 {
    let mut wrapped = angle % TAU;
    if wrapped >= PI {
        wrapped -= TAU;
    } else if wrapped < -PI {
        wrapped += TAU;
    }
    wrapped
}

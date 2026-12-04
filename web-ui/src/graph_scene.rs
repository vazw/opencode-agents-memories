//! The pure sphere scene the graph renders through.
//!
//! Every memory is mapped once onto a unit sphere (Lambert cylindrical
//! equal-area), projected each frame through a fixed pinhole camera, culled at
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
    /// Map every node once: longitude from a Lambert normalisation with the
    /// seam in the widest empty column band, latitude from the Y extent.
    pub fn new(map: &GraphMap) -> Self {
        let n = map.nodes.len();
        if n == 0 {
            return Self { points: Vec::new() };
        }
        let (mut x0, mut x1) = (map.nodes[0].1, map.nodes[0].1);
        let (mut y0, mut y1) = (map.nodes[0].2, map.nodes[0].2);
        for node in &map.nodes {
            x0 = x0.min(node.1);
            x1 = x1.max(node.1);
            y0 = y0.min(node.2);
            y1 = y1.max(node.2);
        }
        let xspan = (x1 - x0).max(1e-6);
        let yspan = (y1 - y0).max(1e-6);

        let mut us: Vec<f32> = map
            .nodes
            .iter()
            .map(|node| ((node.1 - x0) / xspan).clamp(0.0, 1.0))
            .collect();
        us.sort_by(|a, b| a.total_cmp(b));
        // Collapse equal columns: the niche is between distinct positions, so a
        // duplicated X must not shorten the gap before its neighbour.
        us.dedup();
        let m = us.len();
        // f32 spacing perturbs equal gaps by ~1e-8; treat near-equal gaps as a
        // tie so the earliest one wins, as the hand constants require.
        const GAP_EPS: f32 = 1e-6;
        let mut best_gap = -1.0f32;
        let mut seam = 0.5f32;
        for i in 0..m {
            let a = us[i];
            let next = if i + 1 < m { us[i + 1] } else { us[0] + 1.0 };
            let gap = next - a;
            // Strict `>` keeps the earliest gap on ties.
            if gap > best_gap + GAP_EPS {
                best_gap = gap;
                seam = a + gap * 0.5;
            }
        }
        let c = seam - 0.5;

        let mut points = Vec::with_capacity(n);
        for node in &map.nodes {
            let u = (node.1 - x0) / xspan;
            let lam = wrap_pi(TAU * (u - c));
            let v = (2.0 * (node.2 - y0) / yspan - 1.0).clamp(-1.0, 1.0);
            let phi = v.asin();
            points.push(ScenePoint {
                x: phi.cos() * lam.sin(),
                y: phi.sin(),
                z: phi.cos() * lam.cos(),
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

// ---- The WebGL2 arm -------------------------------------------------------
//
// A pass-through over the same `Frame`: the projection stays on the CPU, the
// shader only maps CSS px to clip space. Nothing here runs in the container's
// automated tests (no WebGL2 context exists there); the owner checklist is its
// only proof.

/// The renderer the probe selected; `Canvas2d` is the fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    WebGl2,
    Canvas2d,
}

/// `true` only when a throwaway canvas hands out a WebGL2 context.
pub fn choose_renderer(webgl2: bool) -> Renderer {
    if webgl2 {
        Renderer::WebGl2
    } else {
        Renderer::Canvas2d
    }
}

const VERTEX_SHADER: &str = r#"#version 300 es
in vec2 a_pos;
in float a_r;
in vec3 a_colour;
in float a_alpha;
uniform vec2 u_size;
uniform float u_dpr;
out vec3 v_colour;
out float v_alpha;
void main() {
    vec2 clip = vec2(2.0 * (a_pos.x * u_dpr) / u_size.x - 1.0,
                     1.0 - 2.0 * (a_pos.y * u_dpr) / u_size.y);
    gl_Position = vec4(clip, 0.0, 1.0);
    gl_PointSize = 2.0 * a_r * u_dpr;
    v_colour = a_colour;
    v_alpha = a_alpha;
}"#;

const FRAGMENT_SHADER: &str = r#"#version 300 es
precision mediump float;
in vec3 v_colour;
in float v_alpha;
uniform int u_mode;
out vec4 out_colour;
void main() {
    if (u_mode == 1 && distance(gl_PointCoord, vec2(0.5)) > 0.5) discard;
    out_colour = vec4(v_colour, v_alpha);
}"#;

/// 7 floats per vertex: x, y, r, rgb, alpha.
const STRIDE: i32 = 7 * 4;
const RING_SEGMENTS: usize = 24;

struct GlBatch {
    vao: web_sys::WebGlVertexArrayObject,
    buffer: web_sys::WebGlBuffer,
}

/// One program, one VAO and buffer per primitive kind, one reused vertex array.
pub struct GlScene {
    program: web_sys::WebGlProgram,
    u_mode: Option<web_sys::WebGlUniformLocation>,
    u_size: Option<web_sys::WebGlUniformLocation>,
    u_dpr: Option<web_sys::WebGlUniformLocation>,
    discs: GlBatch,
    lines: GlBatch,
    scratch: js_sys::Float32Array,
    verts: Vec<f32>,
}

fn compile(
    ctx: &web_sys::WebGl2RenderingContext,
    kind: u32,
    source: &str,
) -> Result<web_sys::WebGlShader, String> {
    let shader = ctx.create_shader(kind).ok_or("create_shader failed")?;
    ctx.shader_source(&shader, source);
    ctx.compile_shader(&shader);
    let ok = ctx
        .get_shader_parameter(&shader, web_sys::WebGl2RenderingContext::COMPILE_STATUS)
        .as_bool()
        .unwrap_or(false);
    if ok {
        Ok(shader)
    } else {
        Err(ctx.get_shader_info_log(&shader).unwrap_or_default())
    }
}

fn batch(ctx: &web_sys::WebGl2RenderingContext) -> Result<GlBatch, String> {
    use web_sys::WebGl2RenderingContext as GL;
    let vao = ctx
        .create_vertex_array()
        .ok_or("create_vertex_array failed")?;
    let buffer = ctx.create_buffer().ok_or("create_buffer failed")?;
    ctx.bind_vertex_array(Some(&vao));
    ctx.bind_buffer(GL::ARRAY_BUFFER, Some(&buffer));
    for (slot, size, offset) in [(0, 2, 0), (1, 1, 8), (2, 3, 12), (3, 1, 24)] {
        ctx.enable_vertex_attrib_array(slot);
        ctx.vertex_attrib_pointer_with_i32(slot, size, GL::FLOAT, false, STRIDE, offset);
    }
    ctx.bind_vertex_array(None);
    Ok(GlBatch { vao, buffer })
}

/// Compile, link and bind once. `Err` carries the driver's log; never unwraps.
pub fn gl_init(ctx: &web_sys::WebGl2RenderingContext) -> Result<GlScene, String> {
    use web_sys::WebGl2RenderingContext as GL;
    let vertex = compile(ctx, GL::VERTEX_SHADER, VERTEX_SHADER)?;
    let fragment = compile(ctx, GL::FRAGMENT_SHADER, FRAGMENT_SHADER)?;
    let program = ctx.create_program().ok_or("create_program failed")?;
    ctx.attach_shader(&program, &vertex);
    ctx.attach_shader(&program, &fragment);
    ctx.link_program(&program);
    ctx.delete_shader(Some(&vertex));
    ctx.delete_shader(Some(&fragment));
    let linked = ctx
        .get_program_parameter(&program, GL::LINK_STATUS)
        .as_bool()
        .unwrap_or(false);
    if !linked {
        return Err(ctx.get_program_info_log(&program).unwrap_or_default());
    }
    Ok(GlScene {
        u_mode: ctx.get_uniform_location(&program, "u_mode"),
        u_size: ctx.get_uniform_location(&program, "u_size"),
        u_dpr: ctx.get_uniform_location(&program, "u_dpr"),
        program,
        discs: batch(ctx)?,
        lines: batch(ctx)?,
        scratch: js_sys::Float32Array::new_with_length(0),
        verts: Vec::new(),
    })
}

fn push(verts: &mut Vec<f32>, x: f32, y: f32, r: f32, rgb: [f32; 3], alpha: f32) {
    verts.extend_from_slice(&[x, y, r, rgb[0], rgb[1], rgb[2], alpha]);
}

fn upload(
    ctx: &web_sys::WebGl2RenderingContext,
    batch: &GlBatch,
    scratch: &mut js_sys::Float32Array,
    verts: &[f32],
) {
    use web_sys::WebGl2RenderingContext as GL;
    let len = verts.len() as u32;
    if scratch.length() < len {
        *scratch = js_sys::Float32Array::new_with_length(len);
    }
    use wasm_bindgen::JsCast;
    let view = scratch.subarray(0, len);
    view.copy_from(verts);
    ctx.bind_vertex_array(Some(&batch.vao));
    ctx.bind_buffer(GL::ARRAY_BUFFER, Some(&batch.buffer));
    let object: &js_sys::Object = view.unchecked_ref();
    ctx.buffer_data_with_array_buffer_view(GL::ARRAY_BUFFER, object, GL::DYNAMIC_DRAW);
}

/// `#rgb`, `#rrggbb`, `rgb(...)` or `rgba(...)` to linear 0..1 channels.
fn rgb_of(css: &str) -> [f32; 3] {
    let text = css.trim();
    let channel = |value: f32| (value / 255.0).clamp(0.0, 1.0);
    if let Some(hex) = text.strip_prefix('#') {
        let parse = |slice: &str| {
            u8::from_str_radix(slice, 16)
                .map(f32::from)
                .unwrap_or(255.0)
        };
        return match hex.len() {
            3 => [
                channel(parse(&hex[0..1]) * 17.0),
                channel(parse(&hex[1..2]) * 17.0),
                channel(parse(&hex[2..3]) * 17.0),
            ],
            6 => [
                channel(parse(&hex[0..2])),
                channel(parse(&hex[2..4])),
                channel(parse(&hex[4..6])),
            ],
            _ => [1.0, 1.0, 1.0],
        };
    }
    let Some(inner) = text
        .find('(')
        .zip(text.rfind(')'))
        .filter(|(open, close)| close > open)
        .map(|(open, close)| &text[open + 1..close])
    else {
        return [1.0, 1.0, 1.0];
    };
    let mut parts = inner
        .split(',')
        .filter_map(|part| part.trim().parse::<f32>().ok());
    let mut rgb = [1.0f32; 3];
    for slot in &mut rgb {
        if let Some(value) = parts.next() {
            *slot = channel(value);
        }
    }
    rgb
}

/// Paint the frame. `false` means the context is gone and the caller must fall
/// back to Canvas2D. Edges first at 8% alpha, then far→near discs, then a ring
/// per marked node — the same order Canvas2D uses.
pub fn gl_draw(
    scene: &mut GlScene,
    ctx: &web_sys::WebGl2RenderingContext,
    frame: &Frame,
    fill: &str,
    accent: &str,
) -> bool {
    use web_sys::WebGl2RenderingContext as GL;
    if ctx.is_context_lost() {
        return false;
    }
    let fill = rgb_of(fill);
    let accent = rgb_of(accent);
    ctx.viewport(0, 0, frame.w as i32, frame.h as i32);
    ctx.clear_color(0.0, 0.0, 0.0, 0.0);
    ctx.clear(GL::COLOR_BUFFER_BIT);
    ctx.use_program(Some(&scene.program));
    ctx.enable(GL::BLEND);
    ctx.blend_func(GL::SRC_ALPHA, GL::ONE_MINUS_SRC_ALPHA);
    ctx.disable(GL::DEPTH_TEST);
    ctx.uniform2f(scene.u_size.as_ref(), frame.w as f32, frame.h as f32);
    ctx.uniform1f(
        scene.u_dpr.as_ref(),
        if frame.dpr > 0.0 { frame.dpr } else { 1.0 },
    );

    scene.verts.clear();
    for node in &frame.nodes {
        push(
            &mut scene.verts,
            node.x,
            node.y,
            node.r * 0.9,
            fill,
            node.alpha,
        );
    }
    ctx.uniform1i(scene.u_mode.as_ref(), 1);
    upload(ctx, &scene.discs, &mut scene.scratch, &scene.verts);
    ctx.draw_arrays(GL::POINTS, 0, frame.nodes.len() as i32);

    scene.verts.clear();
    for edge in &frame.edges {
        push(&mut scene.verts, edge.ax, edge.ay, 0.0, fill, 0.08);
        push(&mut scene.verts, edge.bx, edge.by, 0.0, fill, 0.08);
    }
    for node in &frame.nodes {
        if node.mark == Mark::Normal {
            continue;
        }
        let radius = ring_radius(node.r);
        for segment in 0..RING_SEGMENTS {
            let a = std::f32::consts::TAU * segment as f32 / RING_SEGMENTS as f32;
            let b = std::f32::consts::TAU * (segment + 1) as f32 / RING_SEGMENTS as f32;
            push(
                &mut scene.verts,
                node.x + radius * a.cos(),
                node.y + radius * a.sin(),
                0.0,
                accent,
                1.0,
            );
            push(
                &mut scene.verts,
                node.x + radius * b.cos(),
                node.y + radius * b.sin(),
                0.0,
                accent,
                1.0,
            );
        }
    }
    let count = scene.verts.len() as i32 / 7;
    ctx.uniform1i(scene.u_mode.as_ref(), 0);
    upload(ctx, &scene.lines, &mut scene.scratch, &scene.verts);
    ctx.draw_arrays(GL::LINES, 0, count);
    ctx.bind_vertex_array(None);
    !ctx.is_context_lost()
}

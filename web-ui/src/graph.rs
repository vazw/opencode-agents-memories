//! The Memory Explorer Graph screen.
//!
//! One force-directed map of the whole memory store: the server lays out every
//! memory once, `graph_scene` maps it onto a flat, centre-dense unit disc, and
//! this component's draw effect owns the single `Frame` both the canvas and the
//! pick read. A kNN edge layer is the default, a chain-capped shared-tag layer is
//! the toggle, the project filter changes visibility only, and clicking a node
//! opens the bottom drawer that reads the full memory on demand.
//!
//! Nothing here is physics: positions come over the wire.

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
use crate::core_screens::{
    ProfileView, get_user_profile_spec, perform_action, pin_memory_spec, unpin_memory_spec,
};
use crate::dialog_focus::trap_tab;
use crate::graph_scene::{
    FlatMap, Frame, Hit, Mark, PaintGate, View, ZOOM_STEP, drag_exceeded, draw_canvas2d, hit_test,
    hover_for, hover_ring, label_for, project, project_root, root_hover_text,
    suppress_for_interaction, zoom_button,
};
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
// The screen's pure core. None of this touches the DOM.
// ---------------------------------------------------------------------------

/// The zoom clamp's floor.
pub const MIN_SCALE: f32 = 0.05;

/// The zoom clamp's ceiling.
pub const MAX_SCALE: f32 = 40.0;

/// How long the pointer must rest before a hover ring paints.
const HOVER_REST_MS: i32 = 80;

/// The zoom and the pan translate, CSS px. `scale` is clamped so the zoom
/// ratio stays finite and non-zero.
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

/// Clamp a zoom scale into the supported range.
pub fn clamp_scale(scale: f32) -> f32 {
    scale.clamp(MIN_SCALE, MAX_SCALE)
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

/// The tooltip's gap from its mark, CSS px (the pre-flip `+ 12` offset).
const TOOLTIP_GAP: f32 = 12.0;
/// The tooltip's widest box, CSS px: `max-width: 22rem` (styles.css:1666) at the
/// 16 px root. A bound read from the stylesheet, never measured per hover.
pub const TOOLTIP_MAX_W: f32 = 352.0;
/// The tooltip's tallest box, CSS px: four wrapped 0.85 rem lines inside
/// TOOLTIP_MAX_W, which covers mem-web's 96-char excerpt (api/graph.rs:35).
pub const TOOLTIP_MAX_H: f32 = 96.0;

/// The tooltip's inline placement, stage-local CSS px. Anchored 12 px right and
/// below its mark; when a maximum-width box would cross the stage's right edge
/// (or a maximum-height box its bottom) and the anchor is past the stage's
/// midpoint, the box flips to the other side of the mark with a percentage
/// translate, so the flip needs no width or height read. `x`/`y` are the
/// mark's `project`/`project_root` point; `stage_w`/`stage_h` are the signals.
pub fn tooltip_style(x: f32, y: f32, stage_w: f32, stage_h: f32) -> String {
    let flip_x = x + TOOLTIP_GAP + TOOLTIP_MAX_W > stage_w && x > stage_w / 2.0;
    let flip_y = y + TOOLTIP_GAP + TOOLTIP_MAX_H > stage_h && y > stage_h / 2.0;
    let left = if flip_x {
        x - TOOLTIP_GAP
    } else {
        x + TOOLTIP_GAP
    };
    let top = if flip_y {
        y - TOOLTIP_GAP
    } else {
        y + TOOLTIP_GAP
    };
    match (flip_x, flip_y) {
        (false, false) => format!("left:{left}px; top:{top}px"),
        (true, false) => format!("left:{left}px; top:{top}px; transform:translateX(-100%)"),
        (false, true) => format!("left:{left}px; top:{top}px; transform:translateY(-100%)"),
        (true, true) => format!("left:{left}px; top:{top}px; transform:translate(-100%, -100%)"),
    }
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

/// The one detail read a node selection issues.
pub fn detail_request(id: &str) -> RequestSpec {
    let template = paths::endpoint(EndpointId::GetMemory).template;
    RequestSpec::get(paths::fill(template, id))
}

/// The whole-store map read: the mount, and the refetch a pin issues.
pub fn map_request() -> RequestSpec {
    RequestSpec::get(paths::endpoint(EndpointId::GetGraph).template)
}

/// Read `GET /api/graph` through the shared seam.
pub async fn load_map(auth: &AuthContext) -> Result<GraphMap, ApiError> {
    api_request::request::<GraphMap>(&map_request(), auth).await
}

/// The mark a node paints. `Selected` wins, then the payload's own pinned flag,
/// then a kNN neighbour of the selection; `pinned` is the payload's field 5.
pub fn mark_for(index: usize, selected: Option<usize>, pinned: bool, knn: &[usize]) -> Mark {
    if selected == Some(index) {
        Mark::Selected
    } else if pinned {
        Mark::Pinned
    } else if knn.binary_search(&index).is_ok() {
        Mark::Knn
    } else {
        Mark::Normal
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
// The component and the detail drawer.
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
}

impl DragState {
    /// Arm the state at a pointerdown's client coords.
    pub fn begin(&mut self, at: (f32, f32)) {
        self.active = true;
        self.moved = false;
        self.start = at;
    }

    /// The client-px travel since `begin`.
    pub fn delta(&self, current: (f32, f32)) -> (f32, f32) {
        (current.0 - self.start.0, current.1 - self.start.1)
    }

    /// Disarm: a pointerdown is the only thing that arms it again.
    pub fn end(&mut self) {
        self.active = false;
        self.moved = false;
    }
}

fn device_dpr() -> f32 {
    web_sys::window()
        .map(|window| window.device_pixel_ratio() as f32)
        .unwrap_or(1.0)
}

/// The dpr the draw uses: 1 while a drag is in flight, the device ratio
/// otherwise. A non-positive device ratio falls back to 1.
fn paint_dpr(device: f32, dragging: bool) -> f32 {
    if dragging || device <= 0.0 {
        1.0
    } else {
        device
    }
}

/// The inputs that change a static layer. Two equal keys mean the cache canvas
/// still paints exactly what a fresh build would.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheKey {
    pub map_version: String,
    pub map_nodes: usize,
    pub w: f32,
    pub h: f32,
    pub dpr: f32,
    pub scale: f32,
    pub tx: f32,
    pub ty: f32,
    pub filter: Option<usize>,
    pub layer: Layer,
    pub selected: Option<usize>,
    pub fill: String,
    pub accent: String,
}

/// Whether the cache must be rebuilt: nothing built yet, or any key field differs.
pub fn needs_rebuild(previous: Option<&CacheKey>, next: &CacheKey) -> bool {
    previous != Some(next)
}

fn canvas_2d(canvas: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok())
}

/// The detached stage-sized cache canvas. `None` degrades to the direct draw.
fn cache_element() -> Option<HtmlCanvasElement> {
    web_sys::window()?
        .document()?
        .create_element("canvas")
        .ok()?
        .dyn_into::<HtmlCanvasElement>()
        .ok()
}

/// Copy the cache 1:1 into the visible canvas, at identity transform, after
/// clearing it: a source-over blit leaves stale pixels where the cache is
/// transparent. `global_alpha` is reset because an edge stroke leaves it at 0.06.
fn blit_cache(ctx: &CanvasRenderingContext2d, cache: &HtmlCanvasElement, frame: &Frame) {
    let _ = ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    ctx.set_global_alpha(1.0);
    ctx.clear_rect(0.0, 0.0, frame.w as f64, frame.h as f64);
    let _ = ctx.draw_image_with_html_canvas_element(cache, 0.0, 0.0);
}

/// Stroke the hover ring in CSS px under the dpr transform, on top of the frame.
/// Called on BOTH paths: the direct draw no longer carries the ring, because
/// `mark_of` is hover-free.
fn draw_hover_ring(
    ctx: &CanvasRenderingContext2d,
    frame: &Frame,
    hovered: Option<usize>,
    accent: &str,
) {
    let dpr = if frame.dpr > 0.0 { frame.dpr } else { 1.0 } as f64;
    let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
    if let Some((x, y, r)) = hovered.and_then(|index| hover_ring(frame, index as u32)) {
        ctx.set_global_alpha(1.0);
        ctx.set_stroke_style_str(accent);
        ctx.set_line_width(1.5);
        ctx.begin_path();
        let _ = ctx.arc(x as f64, y as f64, r as f64, 0.0, std::f64::consts::TAU);
        ctx.stroke();
    }
    let _ = ctx.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
}

/// The fill and ring colours, read from the document once per draw. The panel
/// background is CSS; the canvas only paints the marks.
fn theme_colours() -> (String, String) {
    // The shell aliases the theme tokens on `.app-shell`, so read the variables
    // there; `:root` only names the Thaw tokens themselves.
    let style = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| {
            document
                .query_selector(".app-shell")
                .ok()
                .flatten()
                .or_else(|| document.document_element())
        })
        .and_then(|element| {
            web_sys::window().and_then(|window| window.get_computed_style(&element).ok().flatten())
        });
    let read = |name: &str, fallback: &str| {
        style
            .as_ref()
            .and_then(|style| style.get_property_value(name).ok())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    (read("--text", "#e6e6e6"), read("--accent", "#4ade80"))
}

/// An empty payload, so a frame can be sized before the map arrives.
fn empty_map() -> GraphMap {
    GraphMap {
        version: String::new(),
        nodes: Vec::new(),
        projects: Vec::new(),
        types: Vec::new(),
        edges: Vec::new(),
        tag_edges: Vec::new(),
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
    let scene = RwSignal::new(None::<FlatMap>);
    let load_error = RwSignal::new(false);
    let transform = RwSignal::new(Transform::default());
    let filter = RwSignal::new(None::<usize>);
    let layer = RwSignal::new(Layer::Knn);
    let selected = RwSignal::new(None::<usize>);
    let hover = RwSignal::new(None::<usize>);
    // The root under the cursor, beside `hover` (a node). Written only by the
    // rAF callback from a queued `HoverState`; names the project in the tooltip.
    let hovered_root = RwSignal::new(None::<usize>);
    let stage_w = RwSignal::new(0.0f32);
    let stage_h = RwSignal::new(0.0f32);
    let draws = RwSignal::new(0u32);
    // The static-layer cache: one detached stage-sized canvas, the key of the
    // frame it holds, and a counter of real builds (never an empty-frame no-op).
    let cache_rebuilds = RwSignal::new(0u32);
    let cache_canvas = StoredValue::new(None::<HtmlCanvasElement>);
    let cache_key = StoredValue::new(None::<CacheKey>);
    // Every drag paint's effective dpr, for the CDP F proof that the one-time
    // 12 MP -> 3 MP resize never repaints the 12 MP store: the proof asserts
    // this list is all 1s. Accumulated non-reactively (a `StoredValue`, no
    // per-frame notify) and published to `paint_dprs` once when the drag ends,
    // so the instrumentation adds no steady-state reactive work.
    let paint_log = StoredValue::new(Vec::<u8>::new());
    let paint_dprs = RwSignal::new(Vec::<u8>::new());
    // True from pointerdown to the terminal pointer path; drives the drag dpr.
    let panning = RwSignal::new(false);
    // The profile root's label; the initial "You" survives a failed read.
    let root_label = RwSignal::new("You".to_string());
    let detail = RwSignal::new(DetailState::Idle);
    let detail_id = RwSignal::new(None::<String>);
    // The drawer's pin gesture: the last failure, and the in-flight guard that
    // makes a double press one POST.
    let pin_error = RwSignal::new(None::<String>);
    let pin_busy = RwSignal::new(false);

    // The pan anchor, latched at pointerdown: a drag never changes meaning
    // under the hand.
    let tx0 = StoredValue::new(0.0f32);
    let ty0 = StoredValue::new(0.0f32);
    let drag_state = StoredValue::new(DragState::default());
    // One rebuild+paint per animation frame while dragging.
    let gate = StoredValue::new(PaintGate::default());
    // The hover rest's token: every arm bumps it, so a stale timer no-ops.
    let rest = StoredValue::new(0u32);
    // Invalidate every pending rest (a press, a pointer exit, a filter change).
    let cancel_rest = move || {
        let _ = rest.try_update_value(|n| *n = n.wrapping_add(1));
    };
    let request_paint = move || {
        let gate = gate;
        let transform = transform;
        let callback = Closure::once_into_js(move || {
            let (pan, hover_next) = gate
                .try_update_value(|pending| (pending.take(), pending.take_hover()))
                .unwrap_or((None, None));
            if let Some((tx, ty)) = pan {
                transform.update(|t| {
                    t.tx = tx;
                    t.ty = ty;
                });
            }
            if let Some(next) = hover_next {
                // The rAF callback is the only writer of `hover`/`hovered_root`.
                // Guarded compares: an unchanged value must not notify the draw.
                let node = next.node.map(|node| node as usize);
                if hover.get_untracked() != node {
                    hover.set(node);
                }
                let root = next.root.map(|root| root as usize);
                if hovered_root.get_untracked() != root {
                    hovered_root.set(root);
                }
            }
        });
        if let Some(window) = web_sys::window() {
            let _ = window.request_animation_frame(callback.unchecked_ref());
        }
    };

    // The single writer: the draw effect builds the frame and paints it, so the
    // pick and the paint can never disagree.
    let frame = StoredValue::new(Frame::default());

    let canvas_ref = NodeRef::<html::Canvas>::new();
    let stage_ref = NodeRef::<html::Div>::new();

    // The one state-clearing path: the surface close and the project filter both
    // land here, so nothing can be left selected without a detail (or the
    // reverse).
    let clear_selection = move || {
        selected.set(None);
        detail.set(DetailState::Idle);
        detail_id.set(None);
        pin_error.set(None);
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
    // `set_timeout` takes an owned callback; the focus retry is the only user.
    let defer = move |ms: i32, action: Box<dyn FnOnce()>| {
        let callback = Closure::once_into_js(action);
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                ms,
            );
        }
    };
    Effect::new(move |_| {
        if drawer_open.get() {
            defer(
                0,
                Box::new(move || {
                    if drawer_ref.get_untracked().is_none() {
                        defer(16, Box::new(focus_drawer));
                    } else {
                        focus_drawer();
                    }
                }),
            );
        }
    });

    // One whole-store read on mount; the payload never refreshes itself. The
    // map and the disc it becomes are written as two statements, so the draw
    // effect tracks both.
    leptos::task::spawn_local({
        let auth = auth.clone();
        async move {
            match load_map(&auth).await {
                Ok(payload) => {
                    scene.set(Some(FlatMap::new(&payload)));
                    map.set(Some(payload));
                }
                Err(_) => load_error.set(true),
            }
        }
    });

    // One profile read beside the graph load: it only labels the root. A failed
    // read or `exists:false` keeps the initial "You" and never blocks the graph.
    leptos::task::spawn_local({
        let auth = auth.clone();
        async move {
            if let Ok(profile) =
                api_request::request::<ProfileView>(&get_user_profile_spec(), &auth).await
            {
                root_label.set(label_for(
                    profile.exists,
                    profile.display_name.as_deref(),
                    profile.user_name.as_deref(),
                ));
            }
        }
    });

    // The draw. Every input that changes the painted frame is read tracked;
    // `draws` is written and never read here.
    let view = move || {
        let t = transform.get();
        View {
            mount: View::mount_for(stage_w.get(), stage_h.get()),
            scale: t.scale,
            tx: t.tx,
            ty: t.ty,
            w: stage_w.get(),
            h: stage_h.get(),
            dpr: device_dpr(),
        }
    };
    Effect::new(move |_| {
        let payload = map.get();
        let flat = scene.get();
        let (w, h) = (stage_w.get(), stage_h.get());
        let t = transform.get();
        let filter_now = filter.get();
        let layer_now = layer.get();
        let hovered = hover.get();
        let chosen = selected.get();

        let Some(canvas) = canvas_ref.get() else {
            return;
        };
        let Some(ctx2d) = canvas_2d(&canvas) else {
            return;
        };

        let empty = empty_map();
        let map_ref = payload.as_ref().unwrap_or(&empty);
        let empty_flat = FlatMap::default();
        let scene_ref = flat.as_ref().unwrap_or(&empty_flat);

        // The selected node's neighbours, resolved once per frame: per-node
        // `neighbours` would rescan every edge 6,000 times.
        let knn = chosen
            .map(|index| {
                let edges = match layer_now {
                    Layer::Knn => &map_ref.edges,
                    Layer::Tags => &map_ref.tag_edges,
                };
                neighbours(edges, map_ref.nodes.len(), index)
            })
            .unwrap_or_default();
        let mark_of = move |index: u32| {
            let index = index as usize;
            let pinned = map_ref.nodes.get(index).is_some_and(|node| node.5 != 0);
            mark_for(index, chosen, pinned, &knn)
        };

        let interacting = panning.get();
        let view = View {
            mount: View::mount_for(w, h),
            scale: t.scale,
            tx: t.tx,
            ty: t.ty,
            w,
            h,
            dpr: paint_dpr(device_dpr(), interacting),
        };
        // Colours are read on every paint, in exactly today's position. The shell
        // has a runtime theme toggle (shell.rs) that re-aliases --text/--accent;
        // the pair is two key fields, so the first paint after a toggle misses the
        // cache and rebuilds once instead of blitting the old palette.
        let (fill, accent) = theme_colours();
        let key = CacheKey {
            map_version: map_ref.version.clone(),
            map_nodes: map_ref.nodes.len(),
            w,
            h,
            dpr: view.dpr,
            scale: t.scale,
            tx: t.tx,
            ty: t.ty,
            filter: filter_now,
            layer: layer_now,
            selected: chosen,
            fill: fill.clone(),
            accent: accent.clone(),
        };
        // `sized` is evaluated BEFORE `needs_rebuild`: a dpr-1 visible canvas must
        // never be blitted by a dpr-2 key, so w/h/dpr are guard-only in practice.
        let sized = canvas.width() == (view.w * view.dpr).round() as u32
            && canvas.height() == (view.h * view.dpr).round() as u32;

        if !interacting
            && sized
            && !needs_rebuild(cache_key.get_value().as_ref(), &key)
            && let Some(cache) = cache_canvas.get_value()
        {
            frame.with_value(|frame| {
                blit_cache(&ctx2d, &cache, frame);
                draw_hover_ring(&ctx2d, frame, hovered, &accent);
            });
            draws.update(|count| *count += 1);
            return;
        }

        // Lazily create the cache; a failed create degrades to the direct draw.
        if cache_canvas.get_value().is_none()
            && let Some(created) = cache_element()
        {
            cache_canvas.set_value(Some(created));
        }
        frame.update_value(|frame| {
            frame.build(map_ref, scene_ref, &view, filter_now, layer_now, mark_of);
            // A drag drops the two memory-edge layers; a hover keeps every layer.
            // Applied after `build`, before the draw, so `pick_frame`/`hit_test`
            // still read the full nodes/roots. Recomputed on every effect run.
            if interacting {
                suppress_for_interaction(frame);
            }
            let usable = frame.w > 0 && frame.h > 0;
            // Only resize the backing store when the effective dpr or the stage
            // changed: assigning width resets the context.
            if canvas.width() != frame.w || canvas.height() != frame.h {
                canvas.set_width(frame.w);
                canvas.set_height(frame.h);
            }
            let cache_ctx = if interacting || !usable {
                None
            } else {
                cache_canvas.get_value().and_then(|cache| {
                    if cache.width() != frame.w || cache.height() != frame.h {
                        cache.set_width(frame.w);
                        cache.set_height(frame.h);
                    }
                    canvas_2d(&cache).map(|ctx| (cache, ctx))
                })
            };
            match cache_ctx {
                Some((cache, ctx)) => {
                    draw_canvas2d(&ctx, frame, &fill, &accent);
                    blit_cache(&ctx2d, &cache, frame);
                    draw_hover_ring(&ctx2d, frame, hovered, &accent);
                    cache_key.set_value(Some(key.clone()));
                    cache_rebuilds.update(|count| *count += 1);
                }
                None => {
                    draw_canvas2d(&ctx2d, frame, &fill, &accent);
                    draw_hover_ring(&ctx2d, frame, hovered, &accent);
                    // An empty frame (and a failed cache) is not a build: the next
                    // paint retries, and no 0x0 no-op counts as one.
                    if !interacting && usable {
                        cache_key.set_value(None);
                    }
                }
            }
        });
        draws.update(|count| *count += 1);
        // The F proof: log every drag paint's effective dpr. A dpr-2 entry here
        // would mean the 12 MP store was repainted mid-drag (a real stutter).
        // Non-reactive: a bare `Vec` push, no notify, no per-frame DOM write.
        if interacting {
            paint_log.update_value(|log| {
                log.push(view.dpr.round() as u8);
                if log.len() > 256 {
                    log.drain(..log.len() - 256);
                }
            });
        }
    });

    // The stage's client rect drives the view — never the window's.
    let publish_stage = move |stage: &web_sys::Element| {
        stage_w.set(stage.client_width().max(1) as f32);
        stage_h.set(stage.client_height().max(1) as f32);
    };
    Effect::new(move |_| {
        let Some(stage) = stage_ref.get() else {
            return;
        };
        let element: web_sys::Element = stage.clone().into();
        let observed = element.clone();
        let callback = Closure::<dyn FnMut(js_sys::Array, ResizeObserver)>::new(
            move |_entries: js_sys::Array, _observer: ResizeObserver| {
                stage_w.set(observed.client_width().max(1) as f32);
                stage_h.set(observed.client_height().max(1) as f32);
            },
        );
        if let Ok(observer) = ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            observer.observe(&element);
            on_cleanup(move || observer.disconnect());
        }
        let _keep_alive = StoredValue::new_local(callback);
        publish_stage(&element);
    });

    // Stage-local pointer CSS px from client coords: the canvas is stage-aligned
    // but `event.offset_x()` is not guaranteed to be, and the pick is stage-local.
    let stage_cursor = move |client: (f32, f32)| {
        stage_ref.get().map_or(client, |stage| {
            let rect = stage.get_bounding_client_rect();
            (client.0 - rect.left() as f32, client.1 - rect.top() as f32)
        })
    };

    // The one pick both hover and click read, then dispatch on its discriminant.
    let hit_target =
        move |offset: (f32, f32)| frame.with_value(|frame| hit_test(frame, offset.0, offset.1));

    // The drawer's own copy: `select_node` takes `auth` by move below.
    let drawer_auth = auth.clone();
    let select_node = move |index: usize| {
        pin_error.set(None);
        let Some(id) = map.with_untracked(|payload| {
            payload
                .as_ref()
                .and_then(|payload| payload.nodes.get(index))
                .map(|node| node.0.clone())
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

    let on_down = move |event: leptos::ev::PointerEvent| {
        event.prevent_default();
        let at = (event.client_x() as f32, event.client_y() as f32);
        drag_state.update_value(|state| state.begin(at));
        // No pan and no dpr drop until the pointer actually travels: a click
        // must not resize the backing store or pan by its drift.
        let t = transform.get_untracked();
        tx0.set_value(t.tx);
        ty0.set_value(t.ty);
        // A fresh drag starts a fresh paint log.
        paint_log.set_value(Vec::new());
        // A press drops any queued hover: the drag's first rAF must not write a
        // hover captured before the press.
        cancel_rest();
        gate.update_value(|gate| {
            gate.take_hover();
        });
    };

    let on_move = move |event: leptos::ev::PointerEvent| {
        let current = (event.client_x() as f32, event.client_y() as f32);
        if drag_state.with_value(|state| state.active) {
            let (dx, dy) = drag_state.with_value(|state| state.delta(current));
            let moved = drag_state.with_value(|state| state.moved) || drag_exceeded(dx, dy);
            if moved {
                drag_state.update_value(|state| state.moved = true);
                // Arm the pan and the dpr drop only once the press is a drag.
                if !panning.get_untracked() {
                    panning.set(true);
                }
                let (x0, y0) = (tx0.get_value(), ty0.get_value());
                // Absolute targets and one rAF: the last move of the burst wins.
                if gate
                    .try_update_value(|gate| gate.offer(x0 + dx, y0 + dy))
                    .unwrap_or(false)
                {
                    request_paint();
                }
            }
            // A press never sets `hover`: the tooltip would chase the pan and a
            // pan would read as a pick.
            return;
        }
        let next = hover_for(hit_target(stage_cursor(current)));
        // Every non-drag move invalidates an earlier rest, even when the pick is
        // unchanged: a rest armed for node A must not commit after the pointer
        // has moved to empty canvas (the committed hover lags 80 ms).
        let token = rest
            .try_update_value(|n| {
                *n = n.wrapping_add(1);
                *n
            })
            .unwrap_or(0);
        if hover.get_untracked() != next.node.map(|node| node as usize)
            || hovered_root.get_untracked() != next.root.map(|root| root as usize)
        {
            defer(
                HOVER_REST_MS,
                Box::new(move || {
                    // A disposed store must not panic: `get_value` aborts
                    // (reactive_graph-0.1.8 traits.rs:748).
                    if rest.try_get_value() != Some(token) {
                        return;
                    }
                    if gate
                        .try_update_value(|gate| gate.offer_hover(next))
                        .unwrap_or(false)
                    {
                        request_paint();
                    }
                }),
            );
        }
    };

    let on_up = move |event: leptos::ev::PointerEvent| {
        if !drag_state.with_value(|state| state.active) {
            return;
        }
        let current = (event.client_x() as f32, event.client_y() as f32);
        let moved = drag_state.with_value(|state| state.moved);
        // Only a drag has a pan to flush and a dpr to restore; a click never
        // armed either, so it leaves the backing store and transform untouched.
        if moved {
            // Flush before restoring dpr: the final move is painted at its final
            // position, then the terminal draw runs at the device ratio.
            if let Some((tx, ty)) = gate.try_update_value(|gate| gate.take()).flatten() {
                transform.update(|t| {
                    t.tx = tx;
                    t.ty = ty;
                });
            }
            if panning.get_untracked() {
                panning.set(false);
            }
            // Publish the drag's paint-dpr log for the CDP F proof.
            paint_dprs.set(paint_log.get_value());
        }
        // Disarmed on both paths: `on_move` gates only on `active`, so a settle
        // that left it set would make the next plain hover pan.
        drag_state.update_value(|state| state.end());
        if moved {
            return;
        }
        match hit_target(stage_cursor(current)) {
            Some(Hit::Node(index)) => select_node(index as usize),
            Some(Hit::Root(0)) => {
                filter.set(None);
                clear_selection();
                // The selected mark may leave the map; `hovered_root` stays (the
                // pointer is still on the root).
                hover.set(None);
            }
            Some(Hit::Root(root)) => {
                filter.set(Some(root as usize - 1));
                clear_selection();
                hover.set(None);
            }
            None => {}
        }
    };

    let on_cancel = move |_event: leptos::ev::PointerEvent| {
        // Drop any queued hover: a tooltip must not appear after the pointer is gone.
        cancel_rest();
        gate.update_value(|gate| {
            gate.take_hover();
        });
        if let Some((tx, ty)) = gate.try_update_value(|gate| gate.take()).flatten() {
            transform.update(|t| {
                t.tx = tx;
                t.ty = ty;
            });
        }
        if panning.get_untracked() {
            panning.set(false);
            paint_dprs.set(paint_log.get_value());
        }
        drag_state.update_value(|state| state.end());
    };

    let on_leave = move |_event: leptos::ev::PointerEvent| {
        // Drop any queued hover, then clear the committed hover: the pointer is gone.
        cancel_rest();
        gate.update_value(|gate| {
            gate.take_hover();
        });
        if let Some((tx, ty)) = gate.try_update_value(|gate| gate.take()).flatten() {
            transform.update(|t| {
                t.tx = tx;
                t.ty = ty;
            });
        }
        if panning.get_untracked() {
            panning.set(false);
            paint_dprs.set(paint_log.get_value());
        }
        // A pointer that leaves mid-drag ends the drag, or it strands dpr 1.
        drag_state.update_value(|state| state.end());
        if hover.get_untracked().is_some() {
            hover.set(None);
        }
        if hovered_root.get_untracked().is_some() {
            hovered_root.set(None);
        }
    };

    // The +/- buttons are the only zoom input: a wheel scrolls the page.
    let zoom = move |factor: f32| {
        let next = zoom_button(view(), factor);
        transform.set(Transform {
            scale: next.scale,
            tx: next.tx,
            ty: next.ty,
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
    let scale = move || format!("{}", transform.get().scale);
    let offset_x = move || format!("{}", transform.get().tx.round() as i64);
    let offset_y = move || format!("{}", transform.get().ty.round() as i64);
    // The effective paint dpr, not the raw device ratio: 1 mid-drag, the device
    // ratio otherwise. The CDP F/F2/F3 probes assert this returns to 2.
    let dpr = move || format!("{}", paint_dpr(device_dpr(), panning.get()));
    let draw_count = move || draws.get().to_string();
    // The real cache builds; `draws - cache_rebuilds` is the blit count.
    let cache_rebuild_count = move || cache_rebuilds.get().to_string();
    // The CDP F proof reads the drag paints' effective dprs. Empty until a drag
    // paints; all `1` on correct code (a `2` here would be a 12 MP repaint).
    let paint_dpr_log = move || {
        paint_dprs.with(|log| {
            log.iter()
                .map(|dpr| dpr.to_string())
                .collect::<Vec<_>>()
                .join(",")
        })
    };
    // Frame-derived counters. `draws.get()` is tracked so the read refreshes on
    // every paint; `frame` itself is a plain StoredValue and would not notify.
    let cross_edges = move || {
        draws.get();
        frame
            .with_value(|frame| frame.cross_edges.len())
            .to_string()
    };
    let hier_edges = move || {
        draws.get();
        frame.with_value(|frame| frame.hier_edges.len()).to_string()
    };
    let root_count = move || {
        draws.get();
        frame.with_value(|frame| frame.roots.len()).to_string()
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
            // ponytail: layout-only row. The inline style keeps the class census at
            // 205 (a `.graph-toolbar` class would need a matching styles.css hook).
            // `flex-wrap` is untested: no pinned viewport provably overflows this row.
            <div
                data-testid="graph-toolbar"
                style="display:flex; align-items:center; gap:0.5rem; flex-wrap:wrap"
            >
                <label class="graph-filter">
                    <span>"Project"</span>
                    <select
                        data-testid="graph-project-filter"
                        prop:value=move || value.map(|index| index.to_string()).unwrap_or_default()
                        on:change=move |event: leptos::ev::Event| {
                            let next = event_target_value(&event).parse::<usize>().ok();
                            filter.set(next);
                            // A rest armed before the filter change must not commit
                            // a tooltip for a node the filter now hides.
                            cancel_rest();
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
                    }
                >
                    {move || match layer.get() {
                        Layer::Knn => "Edges: nearest neighbours",
                        Layer::Tags => "Edges: shared tags",
                    }}
                </button>
                <button
                    type="button"
                    data-testid="graph-zoom-in"
                    aria-label="Zoom in"
                    on:click=move |_event| zoom(ZOOM_STEP)
                >
                    "+"
                </button>
                <button
                    type="button"
                    data-testid="graph-zoom-out"
                    aria-label="Zoom out"
                    on:click=move |_event| zoom(1.0 / ZOOM_STEP)
                >
                    "-"
                </button>
            </div>
        }
    };

    // The profile root's label: inline-styled so no `.class` is emitted (the
    // class-coverage census stays 205). Positioned by `project_root` + (12, -12);
    // hidden until the map loads, so the pre-load stage carries no span.
    let root_label_view = move || {
        let text = root_label.get();
        let flat = scene.get()?;
        let (x, y) = project_root(&flat, &view(), 0)?;
        Some(view! {
            <span
                data-testid="graph-root-label"
                style=format!(
                    "position:absolute; pointer-events:none; transform:translate({}px, {}px)",
                    x + 12.0,
                    y - 12.0,
                )
            >
                {text}
            </span>
        })
    };

    let tooltip = move || {
        // A root hover names the project (or the profile at root 0) first; it is
        // DOM only, so a root hover paints no canvas frame.
        if let Some(root) = hovered_root.get() {
            let labels: Vec<String> = map.with(|payload| {
                payload.as_ref().map_or_else(Vec::new, |payload| {
                    payload
                        .projects
                        .iter()
                        .map(|project| project.label.clone())
                        .collect()
                })
            });
            let Some(text) = root_hover_text(root, &root_label.get_untracked(), &labels) else {
                return ().into_any();
            };
            let view = view();
            let anchor = scene.with(|scene| {
                scene
                    .as_ref()
                    .and_then(|scene| project_root(scene, &view, root))
            });
            let Some((x, y)) = anchor else {
                return ().into_any();
            };
            return view! {
                <p
                    data-testid="graph-tooltip"
                    style=tooltip_style(x, y, stage_w.get(), stage_h.get())
                >
                    {text}
                </p>
            }
            .into_any();
        }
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
        let view = view();
        let anchor = scene.with(|scene| {
            scene
                .as_ref()
                .and_then(|scene| project(scene, &view, index))
        });
        let Some((x, y)) = anchor else {
            return ().into_any();
        };
        view! {
            <p
                data-testid="graph-tooltip"
                style=tooltip_style(x, y, stage_w.get(), stage_h.get())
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
                // Tracked: the label and the pinned paragraph must flip when
                // the refetch replaces the payload.
                let header = map.with(|payload| {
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
                let (project_label, kind, degree, is_pinned) = header;
                // The gesture: pin/unpin through the shared seam, then re-read
                // the map. The label is never flipped optimistically — it is the
                // payload's own field 5, and the refetch is what moves it.
                let toggle_id = body.id.clone();
                let toggle_auth = drawer_auth.clone();
                let toggle = move |_| {
                    if pin_busy.get_untracked() {
                        return;
                    }
                    pin_busy.set(true);
                    let spec = if is_pinned {
                        unpin_memory_spec(&toggle_id)
                    } else {
                        pin_memory_spec(&toggle_id)
                    };
                    let auth = toggle_auth.clone();
                    leptos::task::spawn_local(async move {
                        match perform_action(&spec, &auth).await {
                            Ok(()) => match load_map(&auth).await {
                                Ok(payload) => {
                                    scene.set(Some(FlatMap::new(&payload)));
                                    map.set(Some(payload));
                                    pin_error.set(None);
                                }
                                Err(_) => pin_error.set(Some(
                                    "Pinned, but the map could not be refreshed.".to_string(),
                                )),
                            },
                            Err(failure) => pin_error.set(Some(failure.to_string())),
                        }
                        pin_busy.set(false);
                    });
                };
                let pin_notice = move || {
                    pin_error
                        .get()
                        .map(|message| view! { <p data-testid="graph-pin-error">{message}</p> })
                };
                view! {
                    <>
                        <h3>{project_label}</h3>
                        <p>{format!("{} · {} links", kind, degree)}{is_pinned.then_some(" · pinned")}</p>
                        <p>{body.content.clone()}</p>
                        <ul>
                            {tags.into_iter().map(|tag| view! { <li>{tag}</li> }).collect_view()}
                        </ul>
                        <a href=href>"Open in Explorer"</a>
                        <Button
                            appearance=ButtonAppearance::Subtle
                            attr:data-testid="graph-pin-toggle"
                            disabled=Signal::derive(move || pin_busy.get())
                            on_click=toggle
                        >
                            {if is_pinned { "Unpin" } else { "Pin" }}
                        </Button>
                        {pin_notice}
                    </>
                }
                .into_any()
            }
        };
        view! { <div data-testid="graph-detail">{body}</div> }.into_any()
    };

    view! {
        <section class="graph-panel" data-testid="graph-panel" style="--app-bg: var(--bg)">
            {filter_row}
            <p
                data-testid="graph-status"
                data-node-count=move || node_count().to_string()
                data-edge-count=move || edge_count().to_string()
                data-visible-count=move || visible_count().to_string()
                data-cross-edges=cross_edges
                data-hier-edges=hier_edges
                data-roots=root_count
                data-scale=scale
                data-tx=offset_x
                data-ty=offset_y
                data-dpr=dpr
                data-stage-w=move || stage_width().to_string()
                data-stage-h=move || stage_height().to_string()
                data-draws=draw_count
                data-cache-rebuilds=cache_rebuild_count
                data-paint-dprs=paint_dpr_log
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
                on:pointercancel=on_cancel
                on:pointerleave=on_leave
            >
                <canvas data-testid="graph-canvas" node_ref=canvas_ref></canvas>
                {move || root_label_view()}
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

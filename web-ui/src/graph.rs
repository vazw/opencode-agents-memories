//! The Memory Explorer Graph screen.
//!
//! One force-directed map of the whole memory store: the server lays out every
//! memory once, `graph_scene` maps it onto a unit sphere and projects it through
//! a fixed pinhole camera, and this component's draw effect owns the single
//! `Frame` both the canvas and the pick read. A kNN edge layer is the default, a
//! chain-capped shared-tag layer is the toggle, the project filter changes
//! visibility only, and clicking a node opens the bottom drawer that reads the
//! full memory on demand.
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
use crate::dialog_focus::trap_tab;
use crate::graph_scene::{
    Camera, Frame, GlScene, Mark, PICK_RADIUS, PITCH, Renderer, SphereMap, YAW_PER_PX,
    choose_renderer, draw_canvas2d, gl_draw, gl_init, pick_frame, project, wrap_pi, zoom_about,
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

/// The camera zoom and the pan translate, CSS px. `scale` is clamped so
/// `unproject` never divides by zero.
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

/// The factor one wheel notch applies: up (negative `deltaY`) zooms in.
pub fn wheel_factor(delta_y: f32) -> f32 {
    (-delta_y * 0.0015).exp()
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

/// The one detail read a node selection issues.
pub fn detail_request(id: &str) -> RequestSpec {
    let template = paths::endpoint(EndpointId::GetMemory).template;
    RequestSpec::get(paths::fill(template, id))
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

fn canvas_2d(canvas: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok())
}

/// `?gl=0` forces the Canvas2D arm, so a headless CDP run can always read a 2D
/// canvas.
fn gl_forbidden() -> bool {
    web_sys::window()
        .and_then(|window| window.location().search().ok())
        .is_some_and(|search| search.contains("gl=0"))
}

/// A throwaway canvas answers the renderer question: no state is kept from it.
fn probe_webgl2() -> bool {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return false;
    };
    let Ok(element) = document.create_element("canvas") else {
        return false;
    };
    let Ok(canvas) = element.dyn_into::<HtmlCanvasElement>() else {
        return false;
    };
    canvas
        .get_context("webgl2")
        .ok()
        .flatten()
        .is_some_and(|context| context.is_instance_of::<web_sys::WebGl2RenderingContext>())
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
    let scene = RwSignal::new(None::<SphereMap>);
    let load_error = RwSignal::new(false);
    let transform = RwSignal::new(Transform::default());
    let filter = RwSignal::new(None::<usize>);
    let layer = RwSignal::new(Layer::Knn);
    let selected = RwSignal::new(None::<usize>);
    let hover = RwSignal::new(None::<usize>);
    // ponytail: no UI writes a pin yet; the mark exists so the ring has a slot
    // and a later "pin this memory" control is one `set`. Upgrade: write it.
    let pinned = RwSignal::new(None::<usize>);
    // The sphere's yaw in radians, written by a plain drag.
    let camera_yaw = RwSignal::new(0.0f32);
    let stage_w = RwSignal::new(0.0f32);
    let stage_h = RwSignal::new(0.0f32);
    let draws = RwSignal::new(0u32);
    let detail = RwSignal::new(DetailState::Idle);
    let detail_id = RwSignal::new(None::<String>);

    // The gesture's mode, latched at pointerdown: a drag never changes meaning
    // under the hand.
    let shift = StoredValue::new(false);
    let yaw0 = StoredValue::new(0.0f32);
    let tx0 = StoredValue::new(0.0f32);
    let ty0 = StoredValue::new(0.0f32);
    let drag_state = StoredValue::new(DragState::default());

    // The single writer: the draw effect builds the frame and paints it, so the
    // pick and the paint can never disagree.
    let frame = StoredValue::new(Frame::default());

    // The renderer is probed once; `?gl=0` pins Canvas2D. The GL program is
    // initialised lazily on the first WebGL frame.
    let renderer = RwSignal::new(choose_renderer(probe_webgl2() && !gl_forbidden()));
    let gl_scene = StoredValue::new_local(None::<GlScene>);
    let gl_lost = StoredValue::new_local(None::<Closure<dyn FnMut(web_sys::Event)>>);

    let canvas_ref = NodeRef::<html::Canvas>::new();
    let stage_ref = NodeRef::<html::Div>::new();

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
    // map and the sphere it becomes are written as two statements, so the draw
    // effect tracks both.
    leptos::task::spawn_local({
        let auth = auth.clone();
        async move {
            let spec = RequestSpec::get(paths::endpoint(EndpointId::GetGraph).template);
            match api_request::request::<GraphMap>(&spec, &auth).await {
                Ok(payload) => {
                    scene.set(Some(SphereMap::new(&payload)));
                    map.set(Some(payload));
                }
                Err(_) => load_error.set(true),
            }
        }
    });

    // The draw. Every input that changes the painted frame is read tracked;
    // `draws` is written and never read here.
    let camera = move || {
        let t = transform.get();
        Camera {
            yaw: camera_yaw.get(),
            pitch: PITCH,
            mount: Camera::mount_for(stage_w.get(), stage_h.get()),
            zoom: t.scale,
            tx: t.tx,
            ty: t.ty,
            w: stage_w.get(),
            h: stage_h.get(),
            dpr: device_dpr(),
        }
    };
    Effect::new(move |_| {
        let payload = map.get();
        let sphere = scene.get();
        let (w, h) = (stage_w.get(), stage_h.get());
        let yaw = camera_yaw.get();
        let t = transform.get();
        let filter_now = filter.get();
        let layer_now = layer.get();
        let hovered = hover.get();
        let chosen = selected.get();
        let pinned_now = pinned.get();

        let Some(canvas) = canvas_ref.get() else {
            return;
        };
        let arm = renderer.get();
        let ctx2d = if arm == Renderer::Canvas2d {
            match canvas_2d(&canvas) {
                Some(ctx) => Some(ctx),
                None => return,
            }
        } else {
            None
        };
        if arm == Renderer::WebGl2 && gl_scene.with_value(|scene| scene.is_none()) {
            let Some(gl) = canvas
                .get_context("webgl2")
                .ok()
                .flatten()
                .and_then(|context| context.dyn_into::<web_sys::WebGl2RenderingContext>().ok())
            else {
                renderer.set(Renderer::Canvas2d);
                return;
            };
            match gl_init(&gl) {
                Ok(scene) => {
                    gl_scene.set_value(Some(scene));
                    let lost: Closure<dyn FnMut(web_sys::Event)> =
                        Closure::new(move |event: web_sys::Event| {
                            event.prevent_default();
                            renderer.set(Renderer::Canvas2d);
                        });
                    let _ = canvas.add_event_listener_with_callback(
                        "webglcontextlost",
                        lost.as_ref().unchecked_ref(),
                    );
                    gl_lost.set_value(Some(lost));
                }
                Err(log) => {
                    web_sys::console::error_1(&log.into());
                    renderer.set(Renderer::Canvas2d);
                    return;
                }
            }
        }

        let empty = empty_map();
        let map_ref = payload.as_ref().unwrap_or(&empty);
        let empty_sphere = SphereMap { points: Vec::new() };
        let scene_ref = sphere.as_ref().unwrap_or(&empty_sphere);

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
            if hovered == Some(index) {
                Mark::Hovered
            } else if chosen == Some(index) {
                Mark::Selected
            } else if pinned_now == Some(index) {
                Mark::Pinned
            } else if knn.binary_search(&index).is_ok() {
                Mark::Knn
            } else {
                Mark::Normal
            }
        };

        let camera = Camera {
            yaw,
            pitch: PITCH,
            mount: Camera::mount_for(w, h),
            zoom: t.scale,
            tx: t.tx,
            ty: t.ty,
            w,
            h,
            dpr: device_dpr(),
        };
        let (fill, accent) = theme_colours();
        let arm = renderer.get_untracked();
        frame.update_value(|frame| {
            frame.build(map_ref, scene_ref, &camera, filter_now, layer_now, mark_of);
            canvas.set_width(frame.w);
            canvas.set_height(frame.h);
            if arm == Renderer::Canvas2d {
                if let Some(ctx) = &ctx2d {
                    draw_canvas2d(ctx, frame, &fill, &accent);
                }
                return;
            }
            let gl = canvas
                .get_context("webgl2")
                .ok()
                .flatten()
                .and_then(|context| context.dyn_into::<web_sys::WebGl2RenderingContext>().ok());
            let mut painted = false;
            if let Some(gl) = gl {
                gl_scene.update_value(|scene| {
                    painted = scene
                        .as_mut()
                        .is_some_and(|scene| gl_draw(scene, &gl, frame, &fill, &accent));
                });
            }
            if !painted {
                gl_scene.set_value(None);
                renderer.set(Renderer::Canvas2d);
            }
        });
        draws.update(|count| *count += 1);
    });

    // The stage's client rect drives the camera — never the window's.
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

    let hit_at = move |offset: (f32, f32)| {
        let filter_now = filter.get_untracked();
        frame
            .with_value(|frame| pick_frame(frame, offset.0, offset.1, PICK_RADIUS))
            .filter(|index| {
                map.with_untracked(|payload| {
                    payload
                        .as_ref()
                        .is_some_and(|payload| keeps_node(payload, filter_now, *index as usize))
                })
            })
            .map(|index| index as usize)
    };

    let select_node = move |index: usize| {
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
        shift.set_value(event.shift_key());
        let t = transform.get_untracked();
        yaw0.set_value(camera_yaw.get_untracked());
        tx0.set_value(t.tx);
        ty0.set_value(t.ty);
    };

    let on_move = move |event: leptos::ev::PointerEvent| {
        let current = (event.client_x() as f32, event.client_y() as f32);
        if drag_state.with_value(|state| state.active) {
            let (dx, dy) = drag_state.with_value(|state| state.delta(current));
            if dx.abs() > 3.0 || dy.abs() > 3.0 {
                drag_state.update_value(|state| state.moved = true);
            }
            if shift.get_value() {
                let (x0, y0) = (tx0.get_value(), ty0.get_value());
                transform.update(|t| {
                    t.tx = x0 + dx;
                    t.ty = y0 + dy;
                });
            } else {
                camera_yaw.set(wrap_pi(yaw0.get_value() + dx * YAW_PER_PX));
            }
            // A drag never sets `hover`: the tooltip would chase the spinning
            // sphere, and a shift-pan would read as a pick.
            return;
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
        if !moved && let Some(index) = hit_at(stage_cursor(current)) {
            select_node(index);
        }
        // Disarmed on both paths: `on_move` gates only on `active`, so a settle
        // that left it set would make the next plain hover spin.
        drag_state.update_value(|state| state.end());
    };

    let on_leave = move |_event: leptos::ev::PointerEvent| {
        if hover.get_untracked().is_some() {
            hover.set(None);
        }
    };

    let on_wheel = move |event: leptos::ev::WheelEvent| {
        event.prevent_default();
        let cursor = stage_cursor((event.client_x() as f32, event.client_y() as f32));
        let next = zoom_about(camera(), cursor, wheel_factor(event.delta_y() as f32));
        transform.set(Transform {
            scale: next.zoom,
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
    let yaw_deg = move || format!("{:.3}", camera_yaw.get().to_degrees());
    let dpr = move || format!("{}", device_dpr());
    let draw_count = move || draws.get().to_string();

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
        let camera = camera();
        let anchor = scene.with(|scene| {
            scene
                .as_ref()
                .and_then(|scene| project(scene, &camera, index))
        });
        let Some((x, y)) = anchor else {
            return ().into_any();
        };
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
                data-renderer=move || match renderer.get() {
                    Renderer::WebGl2 => "webgl",
                    Renderer::Canvas2d => "canvas2d",
                }
                data-node-count=move || node_count().to_string()
                data-edge-count=move || edge_count().to_string()
                data-visible-count=move || visible_count().to_string()
                data-scale=scale
                data-yaw=yaw_deg
                data-pitch="15"
                data-tx=offset_x
                data-ty=offset_y
                data-dpr=dpr
                data-stage-w=move || stage_width().to_string()
                data-stage-h=move || stage_height().to_string()
                data-draws=draw_count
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
                {move || {
                    // Reading the arm recreates the element on a flip: a canvas
                    // that held a WebGL context can never hand out a 2D one.
                    let _ = renderer.get();
                    view! { <canvas data-testid="graph-canvas" node_ref=canvas_ref></canvas> }
                }}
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

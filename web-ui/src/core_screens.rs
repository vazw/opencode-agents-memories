//! W6.7 — the four core memory screens: Memories, Tags, Profile and Settings.
//!
//! Each screen follows the W6.5 house pattern:
//!
//! 1. a **pure request spec** (`list_memories_spec`, `list_tags_spec`,
//!    `get_user_profile_spec`, `health_spec`, `stats_spec`, `cleanup_spec`)
//!    built from the pinned [`crate::paths::ENDPOINTS`] templates, so the wasm
//!    tests pin the exact request with no `fetch`;
//! 2. a **pure DTO decode** (`MemoryPage`, `TagsPage`, `ProfileView`,
//!    `HealthStatus`, `StatsView`, `CleanupReport`) matching the `mem-web`
//!    projection;
//! 3. a **pure render shape** (`memories_view`, `tags_view`, `profile_view`,
//!    `settings_view`, `cleanup_outcome_view`, and the `cleanup_next` state
//!    machine) the panel renders from, so the empty / loaded / missing / error
//!    branches are testable without a DOM;
//! 4. the **panel component** itself, which owns the signals and the one
//!    same-origin fetch seam ([`crate::api_request`]). The one destructive call
//!    in the file — `POST /api/cleanup` — is emitted only from an explicit
//!    arm-then-confirm click, never on mount, reload or a timer.
//!
//! Security: every request goes through the existing seam (`prepare` /
//! `request`), so it is same-origin, root-relative and token-bearing
//! (`x-opencode-mem-token`, never `Bearer`). Path parameters are filled through
//! [`crate::paths::encode_component`], and every rendered value is a text node
//! (Leptos escapes it) — there is no unsanitised-HTML path, and no token is ever
//! rendered, logged or persisted.

use std::collections::BTreeMap;
use std::time::Duration;

use leptos::callback::Callable;
use leptos::html;
use leptos::leptos_dom::helpers::{TimeoutHandle, set_timeout_with_handle};
use leptos::prelude::*;
use leptos::reactive::wrappers::write::SignalSetter;
use serde::Deserialize;
use thaw::{
    Badge, BadgeAppearance, BadgeColor, Button, ButtonAppearance, ButtonRef, ButtonSize,
    ButtonType, Card, CardFooter, CardHeader, CardHeaderDescription, ComponentRef, Dialog,
    DialogActions, DialogBody, DialogSurface, DialogTitle, Field, Input, InputSuffix, MessageBar,
    MessageBarBody, MessageBarIntent, Pagination, Popover, PopoverPosition, PopoverTrigger,
    PopoverTriggerType, ProgressBar, Table, TableBody, TableCell, TableHeader, TableHeaderCell,
    TableRow, Tag,
};

use crate::api::auth::{AuthContext, read_marker_token};
use crate::api::envelope::{ApiError, parse_envelope};
use crate::api_request::{self, RequestSpec};
use crate::confirm::{
    ConfirmDeleteButton, ConfirmEvent, ConfirmState, confirm_next, track_section_focus_return,
};
use crate::dialog_focus::trap_tab;
use crate::paths::{EndpointId, endpoint, fill};
use crate::screens::format_created_at;
use crate::state_block::{BlockKind, StateBlock, block_kind};

/// Render a timestamp the endpoint supplied.
///
/// `GET /api/memories` sends an ISO-8601 string (`dto.rs::safe_to_iso_string`),
/// while the session timeline sends unix milliseconds. A millisecond value goes
/// through the house formatter ([`format_created_at`]); an ISO string is already
/// human-readable and is rendered unchanged.
fn format_timestamp(raw: &str) -> String {
    match raw.parse::<i64>() {
        Ok(millis) => format_created_at(millis),
        Err(_) => raw.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Memories (W6.7 Step 4)
// ---------------------------------------------------------------------------

/// One timeline row of `GET /api/memories` (`MemoryItemDto` / `PromptItemDto`,
/// the untagged `TimelineItemDto` union; camelCase, unknown keys ignored).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryItem {
    /// `"memory"` or `"prompt"` (the endpoint's discriminant).
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    pub id: String,
    pub content: String,
    /// The memory class (`note`, `decision`, …); prompts have none.
    #[serde(default)]
    pub memory_type: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// The endpoint's ISO-8601 stamp.
    #[serde(default)]
    pub created_at: String,
    /// Prompts carry no pin flag; the default keeps one DTO for both variants.
    #[serde(default)]
    pub is_pinned: bool,
    /// Only prompt rows carry a session id.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
}

impl MemoryItem {
    /// Whether this timeline row is a captured prompt rather than a memory.
    pub fn is_prompt(&self) -> bool {
        self.kind.as_deref() == Some("prompt")
    }
}

/// The `PaginatedDto<TimelineItemDto>` payload of `GET /api/memories`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPage {
    #[serde(default)]
    pub items: Vec<MemoryItem>,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub page: usize,
    #[serde(default)]
    pub page_size: usize,
    #[serde(default)]
    pub total_pages: usize,
}

/// One rendered memory row (already flattened out of the DTO).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRowView {
    pub id: String,
    pub content: String,
    pub tags: Vec<String>,
    pub created_at: String,
    pub is_pinned: bool,
    pub is_prompt: bool,
}

/// The Memories screen's render shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoriesView {
    Loading,
    Empty {
        total: usize,
    },
    Loaded {
        rows: Vec<MemoryRowView>,
        total: usize,
        page: usize,
        page_size: usize,
        total_pages: usize,
    },
    Error(String),
}

/// Map the listing payload onto the render shape.
pub fn memories_view(page: &MemoryPage) -> MemoriesView {
    if page.items.is_empty() {
        return MemoriesView::Empty { total: page.total };
    }
    MemoriesView::Loaded {
        rows: page
            .items
            .iter()
            .map(|item| MemoryRowView {
                id: item.id.clone(),
                content: item.content.clone(),
                tags: item.tags.clone(),
                created_at: format_timestamp(&item.created_at),
                is_pinned: item.is_pinned,
                is_prompt: item.is_prompt(),
            })
            .collect(),
        total: page.total,
        page: page.page,
        page_size: page.page_size,
        total_pages: page.total_pages,
    }
}

/// `GET /api/memories?page=…&pageSize=…[&tags=…][&includePrompts=false]`.
///
/// One `tags` pair per entry (the memory-tag filter; `tag=` is the server's
/// container-scope parameter and is never sent from here). `includePrompts` is
/// sent only when false (the server's default is true).
pub fn list_memories_spec(
    page: usize,
    page_size: usize,
    tags: &[&str],
    include_prompts: bool,
) -> RequestSpec {
    let mut spec = RequestSpec::get(endpoint(EndpointId::ListMemories).template)
        .with_query("page", page.to_string())
        .with_query("pageSize", page_size.to_string());
    for tag in tags {
        spec = spec.with_query("tags", (*tag).to_string());
    }
    if !include_prompts {
        spec = spec.with_query("includePrompts", "false");
    }
    spec
}

/// `GET /api/search?q=…&page=…&pageSize=…` (the search route takes no tag).
pub fn search_spec(q: &str, page: usize, page_size: usize) -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::Search).template)
        .with_query("q", q)
        .with_query("page", page.to_string())
        .with_query("pageSize", page_size.to_string())
}

/// The one mode rule: tags win; else a non-blank query searches; else list.
pub fn memories_request(
    query: &str,
    tags: &[String],
    page: usize,
    page_size: usize,
) -> RequestSpec {
    if !tags.is_empty() {
        let refs: Vec<&str> = tags.iter().map(String::as_str).collect();
        list_memories_spec(page, page_size, &refs, false)
    } else if !query.trim().is_empty() {
        search_spec(query.trim(), page, page_size)
    } else {
        list_memories_spec(page, page_size, &[], false)
    }
}

/// Debounce state of the Memories search box. `pending` is the trimmed text
/// last typed, `fired` the trimmed text last sent; trimming is the normaliser
/// that stops a trailing space re-firing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchDebounce {
    pub pending: Option<String>,
    pub fired: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchDebounceEvent {
    Typed(String),
    Elapsed,
    Submit,
}

/// One transition. `Some(q)` means a request is due, and `Some("")` means
/// "clear the filter" — not "do nothing".
pub fn search_debounce_step(
    state: &SearchDebounce,
    event: SearchDebounceEvent,
) -> (SearchDebounce, Option<String>) {
    match event {
        SearchDebounceEvent::Typed(text) => (
            SearchDebounce {
                pending: Some(text.trim().to_string()),
                fired: state.fired.clone(),
            },
            None,
        ),
        SearchDebounceEvent::Elapsed => {
            if state.pending.is_some() && state.pending != state.fired {
                let fired = state.pending.clone();
                (
                    SearchDebounce {
                        pending: state.pending.clone(),
                        fired,
                    },
                    state.pending.clone(),
                )
            } else {
                (state.clone(), None)
            }
        }
        // An explicit Enter must always act, even when the timer just fired
        // the same text — the dedupe never swallows it.
        SearchDebounceEvent::Submit => {
            let fired = state.pending.clone();
            (
                SearchDebounce {
                    pending: state.pending.clone(),
                    fired: fired.clone(),
                },
                fired,
            )
        }
    }
}

/// The `tags=` values of a location search string, percent-decoded, trimmed,
/// empties dropped, de-duplicated (first wins).
pub fn initial_tags(search: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pair in search.trim_start_matches('?').split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key != "tags" {
            continue;
        }
        let tag = crate::paths::decode_component(value).trim().to_string();
        if !tag.is_empty() && !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

/// `POST /api/memories/{id}/pin` (the id is one percent-encoded segment).
pub fn pin_memory_spec(id: &str) -> RequestSpec {
    RequestSpec::post(fill(endpoint(EndpointId::PinMemory).template, id))
}

/// `POST /api/memories/{id}/unpin`.
pub fn unpin_memory_spec(id: &str) -> RequestSpec {
    RequestSpec::post(fill(endpoint(EndpointId::UnpinMemory).template, id))
}

/// `DELETE /api/memories/{id}`.
pub fn delete_memory_spec(id: &str) -> RequestSpec {
    RequestSpec::delete(fill(endpoint(EndpointId::DeleteMemory).template, id))
}

/// Run one request through the shared seam and hand back the raw answer.
///
/// The screen-local decoders ([`crate::screens::delete_outcome`],
/// [`health_outcome`] and [`cleanup_outcome`]) receive the raw status because
/// each one's classification depends on it as well as on the bytes:
/// `delete_outcome` and `health_outcome` decode the body first and then require
/// a `2xx` with `success: true`, while `cleanup_outcome` short-circuits `501`
/// before decoding, so a `501` body is never parsed and never reaches a
/// generic error view. The request is still prepared by
/// [`api_request::prepare`]: same-origin, same-origin credentials, token
/// header included (`x-opencode-mem-token`, never `Bearer`).
async fn fetch_status_and_bytes(
    spec: &RequestSpec,
    auth: &AuthContext,
) -> Result<(u16, Vec<u8>), ApiError> {
    let (url, init) = api_request::prepare::<serde_json::Value>(spec, auth)?;
    let window = web_sys::window().ok_or(ApiError::Transport)?;
    let response =
        wasm_bindgen_futures::JsFuture::from(window.fetch_with_str_and_init(&url, &init))
            .await
            .map_err(api_request::map_transport)?;
    let response: web_sys::Response =
        wasm_bindgen::JsCast::dyn_into(response).map_err(api_request::map_transport)?;
    let status = response.status();
    let buffer = wasm_bindgen_futures::JsFuture::from(
        response.array_buffer().map_err(|_| ApiError::Transport)?,
    )
    .await
    .map_err(api_request::map_transport)?;
    Ok((status, js_sys::Uint8Array::new(&buffer).to_vec()))
}

/// Run a data-less mutation through the shared seam.
///
/// `POST …/pin`, `POST …/unpin` and `DELETE /api/memories/{id}` all answer a
/// success envelope without the `data` payload [`api_request::request`]
/// requires, so the body goes through the same bounded
/// [`crate::screens::delete_outcome`] decoder the session delete uses. The
/// request itself is still prepared by [`api_request::prepare`]: same-origin,
/// same-origin credentials, token header included.
pub(crate) async fn perform_action(spec: &RequestSpec, auth: &AuthContext) -> Result<(), ApiError> {
    let (status, bytes) = fetch_status_and_bytes(spec, auth).await?;
    crate::screens::delete_outcome(status, &bytes)
}

/// How many characters of a memory body a card shows before "Show more".
pub const PREVIEW_CHARS: usize = 320;

/// Split a body into a preview of at most [`PREVIEW_CHARS`] characters (cut at a
/// word boundary when one exists) and the rest. Lossless: `preview + rest`
/// is the original, and the cut is always on a character boundary.
pub fn memory_preview(content: &str) -> (String, Option<String>) {
    let Some((limit, _)) = content.char_indices().nth(PREVIEW_CHARS) else {
        return (content.to_string(), None);
    };
    let head = &content[..limit];
    let cut = head
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map(|(at, c)| at + c.len_utf8())
        .filter(|at| *at > 0)
        .unwrap_or(limit);
    (content[..cut].to_string(), Some(content[cut..].to_string()))
}

/// The body a card shows: the preview alone when collapsed, the WHOLE body when
/// expanded. Never `preview` and `rest` in two elements — that split is what put
/// the toggle inside a sentence (the details/summary pair this replaced).
pub fn memory_body(expanded: bool, preview: &str, rest: Option<&str>) -> String {
    if expanded {
        format!("{preview}{}", rest.unwrap_or(""))
    } else {
        preview.to_string()
    }
}

/// The toggle's label. A `'static` pair, so the CDP assertion and the view
/// cannot drift.
pub fn memory_toggle_label(expanded: bool) -> &'static str {
    if expanded { "Show less" } else { "Show more" }
}

pub const MEMORY_TOGGLE_TESTID: &str = "memory-toggle";
pub const MEMORY_TOGGLE_CLASS: &str = "memory-toggle";

/// The Memories screen's fixed page size.
///
/// Decided by the step-6 CDP `docHeight` measurement (MEASURED, 2026-11-06,
/// lane port 3777, fresh store, 13 project memories, release build, headed
/// Chrome at a 1279×800 CSS viewport — the headed window cannot hit exactly
/// 1280; the 1-px rounding cannot move the ruling across its ~1250-px gap):
/// 10 rows → 3835 px, 8 rows → 3128 px. Both exceed the ~2500 px bar, so the
/// blueprint's "else 8 and re-measure" branch applies and **8 stands**; the
/// residual height (the 320-char previews keep cards ~340 px tall) is
/// documented in the wave evidence, not chased by a third value the
/// blueprint never authorized.
pub const MEMORY_PAGE_SIZE: usize = 8;

/// The page to load after a shrink left the current page empty.
///
/// Returns `Some(clamped)` **iff** the fresh answer was empty — `page > 1`,
/// the store is non-empty (`total > 0`), the size is usable (`page_size > 0`)
/// and the current page is past the last page (`page > total_pages`, with
/// `total_pages = total.div_ceil(page_size)`, the server's own comparator in
/// `crates/mem-web/src/api/memories.rs`). Otherwise `None`: re-fetch the same
/// page (empty store, first page, in-bounds page) — never clamp a page the
/// user is reading, never divide by zero.
pub fn page_after_shrink(total: usize, page: usize, page_size: usize) -> Option<usize> {
    if page_size == 0 || total == 0 || page <= 1 {
        return None;
    }
    let total_pages = total.div_ceil(page_size);
    if page > total_pages {
        Some(total_pages)
    } else {
        None
    }
}

/// The empty-state copy of the Memories screen.
///
/// A **bare** store (`total == 0`) has nothing recorded; a **filtered** empty
/// answer has a store behind it — the copy names the total so the user can
/// tell "nothing there" from "nothing matched".
pub fn memories_empty_copy(total: usize, filtered: bool) -> String {
    if filtered {
        format!("No memories match the current filter (total {total}).")
    } else {
        "No memories recorded yet.".to_string()
    }
}

/// The most tag chips a card renders.
pub const VISIBLE_TAGS: usize = 4;

/// The first [`VISIBLE_TAGS`] tags and how many more there are.
pub fn visible_tags(tags: &[String]) -> (&[String], usize) {
    let shown = tags.len().min(VISIBLE_TAGS);
    (&tags[..shown], tags.len() - shown)
}

/// The tags a collapsed card does not render: the tail of the same slice
/// [`visible_tags`] takes its prefix from, so the two cannot disagree.
pub fn hidden_tags(tags: &[String]) -> &[String] {
    &tags[visible_tags(tags).0.len()..]
}

/// The `+N more` control's text, `None` when nothing is hidden — a card with
/// four tags must never grow a `+0 more` control.
pub fn memory_tag_more_label(hidden: usize) -> Option<String> {
    (hidden > 0).then(|| format!("+{hidden} more"))
}

pub const MEMORY_TAG_MORE_TESTID: &str = "memory-tag-more";
pub const MEMORY_TAG_MORE_CLASS: &str = "memory-tag-more";

/// A card's whole tag set as a JSON array (the `data-tags` attribute). Built by
/// `serde_json`, so a tag containing `"` or `\` cannot break the attribute.
pub fn tags_json(tags: &[String]) -> String {
    serde_json::Value::Array(
        tags.iter()
            .cloned()
            .map(serde_json::Value::String)
            .collect(),
    )
    .to_string()
}

/// "1-20 of 3827" (1-based, inclusive); "0 of 0" when empty.
pub fn range_text(page: usize, page_size: usize, total: usize) -> String {
    if total == 0 || page_size == 0 {
        return format!("0 of {total}");
    }
    let start = page.max(1).saturating_sub(1).saturating_mul(page_size) + 1;
    let end = page.max(1).saturating_mul(page_size).min(total);
    format!("{start}-{end} of {total}")
}

/// One filter chip. The visible four and the revealed remainder are the same
/// constructor, so a revealed chip cannot lack the handler or the label.
fn tag_chip(tag: String, on_tag: Callback<String>) -> impl IntoView {
    let label = format!("Filter by tag: {tag}");
    let value = tag.clone();
    view! {
        <Button
            appearance=ButtonAppearance::Subtle
            size=Signal::derive(|| ButtonSize::Small)
            button_type=ButtonType::Button
            attr:aria-label=label
            attr:data-testid="memory-tag-pill"
            on_click=move |_| on_tag.run(value.clone())
        >
            <Tag>{tag}</Tag>
        </Button>
    }
}

/// One rendered memory row with its pin/unpin/delete controls.
///
/// Eight arguments is the shape of the row: the data, the reload, the two
/// signals that drive its gestures, the two callbacks it can raise, the focus
/// fallback, and the auth context. A struct would only move the list.
#[allow(clippy::too_many_arguments)]
fn memory_row(
    row: MemoryRowView,
    reload: Callback<()>,
    action_error: RwSignal<Option<String>>,
    confirm: RwSignal<ConfirmState>,
    request_delete: Callback<String>,
    on_tag: Callback<String>,
    fallback: NodeRef<html::Span>,
    auth: AuthContext,
) -> impl IntoView {
    let pinned = row.is_pinned;
    let is_prompt = row.is_prompt;

    let pin_id = row.id.clone();
    let pin_auth = auth.clone();
    let pin = move |_| {
        let spec = if pinned {
            unpin_memory_spec(&pin_id)
        } else {
            pin_memory_spec(&pin_id)
        };
        let auth = pin_auth.clone();
        leptos::task::spawn_local(async move {
            match perform_action(&spec, &auth).await {
                Ok(()) => {
                    action_error.set(None);
                    reload.run(());
                }
                Err(failure) => action_error.set(Some(failure.to_string())),
            }
        });
    };

    // The row's Delete button only arms the gate; the gate's Confirm button is
    // the one path to `request_delete`, and the request spec there is built
    // from `step.run` alone (never from render state).
    let delete_ref = NodeRef::<html::Span>::new();
    let delete_area = {
        let id = row.id.clone();
        move || {
            view! {
                <span node_ref=delete_ref>
                    <ConfirmDeleteButton
                        confirm=confirm
                        id=id.clone()
                        invoker=delete_ref
                        fallback=fallback
                        testid="memory-delete"
                        appearance=ButtonAppearance::Subtle
                        on_run=request_delete
                    />
                </span>
            }
        }
    };

    let kind = if is_prompt { "prompt" } else { "memory" };
    let data_tags = tags_json(&row.tags);
    let (shown, _hidden) = visible_tags(&row.tags);
    let shown: Vec<String> = shown.to_vec();
    let revealed: Vec<String> = hidden_tags(&row.tags).to_vec();
    let hidden_count = revealed.len();
    let tags_open = RwSignal::new(false);
    // Today's accessible name, preserved: the hidden tag NAMES, not just a count.
    // `if/else`, not `.then(..).unwrap_or_default()` — the chain is
    // clippy::obfuscated_if_else and fails Step 7's -D warnings.
    let more_aria = if hidden_count > 0 {
        format!("{hidden_count} more tags: {}", revealed.join(", "))
    } else {
        String::new()
    };
    let (preview, rest) = memory_preview(&row.content);
    let expanded = RwSignal::new(false);
    let has_rest = rest.is_some();
    let preview_body = preview.clone();
    let rest_body = rest.clone();
    let body = move || memory_body(expanded.get(), &preview_body, rest_body.as_deref());

    view! {
        <li data-testid="memory-row" data-tags=data_tags>
            <Card class="memory-card">
                <CardHeader>
                    <Badge>{kind}</Badge>
                    {pinned
                        .then(|| {
                            view! { <Badge appearance=BadgeAppearance::Outline>"pinned"</Badge> }
                        })}
                    // The `card_header_description` slot: the timestamp renders
                    // in the header's description line (grid row 2), under the
                    // kind/pinned badges.
                    <CardHeaderDescription slot>
                        <span data-testid="memory-created">{row.created_at}</span>
                    </CardHeaderDescription>
                </CardHeader>
                <div class="memory-card-tags" data-testid="memory-tags">
                    {shown
                        .iter()
                        .map(|tag| tag_chip(tag.clone(), on_tag))
                        .collect_view()}
                    {move || {
                        if !tags_open.get() {
                            return ().into_any();
                        }
                        view! {
                            <>{revealed
                                .iter()
                                .map(|tag| tag_chip(tag.clone(), on_tag))
                                .collect_view()}</>
                        }
                            .into_any()
                    }}
                    {move || {
                        if tags_open.get() || hidden_count == 0 {
                            return ().into_any();
                        }
                        view! {
                            <Button
                                class=MEMORY_TAG_MORE_CLASS
                                appearance=ButtonAppearance::Subtle
                                size=Signal::derive(|| ButtonSize::Small)
                                button_type=ButtonType::Button
                                attr:data-testid=MEMORY_TAG_MORE_TESTID
                                attr:aria-label=more_aria.clone()
                                attr:aria-expanded="false"
                                on_click=move |_| tags_open.set(true)
                            >
                                {memory_tag_more_label(hidden_count).unwrap_or_default()}
                            </Button>
                        }
                            .into_any()
                    }}
                </div>
                <div class="memory-content" data-testid="memory-content">{body}</div>
                {has_rest
                    .then(move || {
                        view! {
                            <Button
                                class=MEMORY_TOGGLE_CLASS
                                appearance=ButtonAppearance::Subtle
                                size=Signal::derive(|| ButtonSize::Small)
                                button_type=ButtonType::Button
                                attr:data-testid=MEMORY_TOGGLE_TESTID
                                attr:aria-expanded=move || if expanded.get() { "true" } else { "false" }
                                on_click=move |_| expanded.update(|open| *open = !*open)
                            >
                                {move || memory_toggle_label(expanded.get())}
                            </Button>
                        }
                    })}
                {(!is_prompt)
                    .then(move || {
                        view! {
                            <CardFooter class="memory-card-foot">
                                <Button
                                    appearance=ButtonAppearance::Subtle
                                    attr:data-testid="memory-pin"
                                    on_click=pin
                                >
                                    {if pinned { "Unpin" } else { "Pin" }}
                                </Button>
                                {delete_area}
                            </CardFooter>
                        }
                    })}
            </Card>
        </li>
    }
}

/// The W6.7 Memories screen.
#[component]
pub fn MemoriesPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let page = RwSignal::new(1_usize);
    let page_size = RwSignal::new(MEMORY_PAGE_SIZE);
    let query = RwSignal::new(String::new());
    let tags = RwSignal::new(
        web_sys::window()
            .and_then(|window| window.location().search().ok())
            .map(|search| initial_tags(&search))
            .unwrap_or_default(),
    );
    let state = RwSignal::new(MemoriesView::Loading);
    let action_error = RwSignal::new(None::<String>);
    let confirm = RwSignal::new(ConfirmState::default());

    let reload = Callback::new({
        let auth = auth.clone();
        move |_: ()| {
            let auth = auth.clone();
            // A list refresh invalidates any arm: a stale pending id must never
            // survive to delete a row the user can no longer see.
            confirm.set(confirm_next(&confirm.get_untracked(), ConfirmEvent::Cancel).state);
            let spec = memories_request(
                &query.get_untracked(),
                &tags.get_untracked(),
                page.get_untracked(),
                page_size.get_untracked(),
            );
            state.set(MemoriesView::Loading);
            // The shrink re-fetch: a page change re-fires the effect above.
            // When the fresh answer is EMPTY and the shrink put us past the
            // last page, clamp to the last page (`page_after_shrink`) and let
            // the effect re-run — the failed-fetch-leaves-page-untouched and
            // reload-reads-page-untracked contracts below still hold, because
            // the clamp is a plain `page.set` that only fires on the empty
            // answer.
            leptos::task::spawn_local(async move {
                match api_request::request::<MemoryPage>(&spec, &auth).await {
                    Ok(found) => {
                        state.set(memories_view(&found));
                        if let MemoriesView::Empty { total } = state.get_untracked() {
                            let current = page.get_untracked();
                            if let Some(clamped) =
                                page_after_shrink(total, current, page_size.get_untracked())
                            {
                                page.set(clamped);
                            }
                        }
                    }
                    Err(failure) => state.set(MemoriesView::Error(failure.to_string())),
                }
            });
        }
    });

    // Every fetch driven by a filter change goes back to page 1: through the
    // page effect when the page moves, directly when it was already 1 (never both).
    let refresh = Callback::new(move |_: ()| {
        if page.get_untracked() == 1 {
            reload.run(());
        } else {
            page.set(1);
        }
    });

    // The search debounce (G3): keystrokes only record the text and re-arm a
    // 300 ms timer; the timer applies `Elapsed`, which fires once per changed
    // query. The handle lives in a StoredValue and is cleared on every
    // keystroke, so a typing burst never leaves a stale timer behind.
    const SEARCH_DEBOUNCE_MS: u64 = 300;
    let debounce = StoredValue::new(SearchDebounce::default());
    let timer = StoredValue::new(None::<TimeoutHandle>);
    let cancel_timer = move || {
        timer.update_value(|handle| {
            if let Some(handle) = handle.take() {
                handle.clear();
            }
        });
    };
    // Enter is explicit: it always fires, bypassing the dedupe.
    let submit_search = Callback::new(move |_: ()| {
        cancel_timer();
        let (next, fire) = search_debounce_step(&debounce.get_value(), SearchDebounceEvent::Submit);
        debounce.set_value(next);
        if fire.is_some() {
            refresh.run(());
        }
    });
    // Clear resets the machine to `Some("")/Some("")` — one activation, one
    // unfiltered request, and the watcher's later `Elapsed` is suppressed
    // because `pending == fired`. thaw writes the empty string back into the
    // input through the two-way binding, so the DOM is never touched here.
    let clear_search = Callback::new(move |_: ()| {
        cancel_timer();
        query.set(String::new());
        debounce.set_value(SearchDebounce {
            pending: Some(String::new()),
            fired: Some(String::new()),
        });
        refresh.run(());
    });
    // With `immediate = false` the handler does not run on the first
    // invocation, so no `prev.is_none()` guard is needed.
    Effect::watch(
        move || query.get(),
        move |text, _, _| {
            let (next, _) = search_debounce_step(
                &debounce.get_value(),
                SearchDebounceEvent::Typed(text.clone()),
            );
            debounce.set_value(next);
            cancel_timer();
            // The handle API answers `Result`: a failure means no timer was
            // armed (no window to schedule on), so nothing is stored and
            // nothing later fires — never unwrapped, per the panic gate.
            if let Ok(handle) = set_timeout_with_handle(
                move || {
                    let (next, fire) =
                        search_debounce_step(&debounce.get_value(), SearchDebounceEvent::Elapsed);
                    debounce.set_value(next);
                    if fire.is_some() {
                        refresh.run(());
                    }
                },
                Duration::from_millis(SEARCH_DEBOUNCE_MS),
            ) {
                timer.set_value(Some(handle));
            }
        },
        false,
    );

    // The initial load and every page change. `reload` reads everything else
    // untracked, so this effect depends on `page` alone.
    Effect::new(move |_| {
        let _ = page.get();
        reload.run(());
    });

    // The only path from a confirmed gate to the network.
    let request_delete = Callback::new({
        let auth = auth.clone();
        move |id: String| {
            let spec = delete_memory_spec(&id);
            let auth = auth.clone();
            leptos::task::spawn_local(async move {
                let result = perform_action(&spec, &auth).await;
                // `Finished` on EVERY exit path, before the reload: a transient
                // failure must not leave `running` stuck, or the row's Delete
                // button never works again for the rest of the session.
                confirm.set(confirm_next(&confirm.get_untracked(), ConfirmEvent::Finished).state);
                match result {
                    Ok(()) => {
                        action_error.set(None);
                        reload.run(());
                    }
                    Err(failure) => action_error.set(Some(failure.to_string())),
                }
            });
        }
    });

    let add_tag = Callback::new(move |tag: String| {
        let already = tags.with_untracked(|current| current.contains(&tag));
        if !already {
            tags.update(|current| current.push(tag));
            refresh.run(());
        }
    });
    let remove_tag = move |tag: String| {
        tags.update(|current| current.retain(|existing| existing != &tag));
        refresh.run(());
    };
    let clear_tags = move |_| {
        tags.set(Vec::new());
        refresh.run(());
    };

    // Focus returns here when a deleted row took its own Delete button with it.
    let row_fallback = NodeRef::<html::Span>::new();

    let page_count = Signal::derive(move || match state.get() {
        MemoriesView::Loaded { total_pages, .. } => total_pages.max(1),
        _ => 1,
    });
    let filter_active = move || !tags.get().is_empty();
    let range = move || match state.get() {
        MemoriesView::Loaded {
            total,
            page: current,
            page_size: size,
            ..
        } => range_text(current, size, total),
        MemoriesView::Empty { total } => format!("0 of {total}"),
        _ => String::new(),
    };

    view! {
        <section class="memories-panel" data-testid="memories-panel">
            <h2>"Memories"</h2>
            <div class="memories-filters" data-testid="memories-filters">
                <Field label="Search" class="memories-search-field">
                    // The explicit id is dropped ON PURPOSE (blueprint r2,
                    // gate-modified): thaw 0.4.8 pins the Label's `for` to the
                    // Field's internal uuid (field.rs:26,54) while an explicit
                    // child id wins only for the control's id attribute
                    // (field.rs:175-206) — keeping it would strand the label.
                    // Name/class/testid/value/keydown are untouched.
                    <Input
                        name="q"
                        class="memories-search"
                        attr:data-testid="memories-search"
                        placeholder="Search memories"
                        value=query
                        on:keydown=move |event: leptos::ev::KeyboardEvent| {
                            if event.key() == "Enter" {
                                submit_search.run(());
                            }
                        }
                    >
                        // The suffix slot is statically present
                        // (`InputSuffix.if_` is a plain bool, read outside any
                        // reactive closure) — the gutter is reserved by the
                        // slot; the BUTTON inside it is reactive via `then`.
                        // Re-creating the `Input` on the empty/non-empty
                        // transition would destroy focus.
                        <InputSuffix slot>
                            <span class="memories-search-clear-slot">
                                {move || (!query.get().trim().is_empty()).then(|| view! {
                                    <Button
                                        appearance=ButtonAppearance::Subtle
                                        size=Signal::derive(|| ButtonSize::Small)
                                        button_type=ButtonType::Button
                                        attr:aria-label="Clear search"
                                        attr:data-testid="memories-search-clear"
                                        on_click=move |_| clear_search.run(())
                                    >
                                        "×"
                                    </Button>
                                })}
                            </span>
                        </InputSuffix>
                    </Input>
                </Field>
                {move || {
                    tags.get()
                        .into_iter()
                        .map(|tag| {
                            let label = format!("Remove tag: {tag}");
                            let value = tag.clone();
                            view! {
                                <Button
                                    appearance=ButtonAppearance::Subtle
                                    size=Signal::derive(|| ButtonSize::Small)
                                    button_type=ButtonType::Button
                                    attr:aria-label=label
                                    attr:data-testid="memory-filter-pill"
                                    on_click=move |_| remove_tag(value.clone())
                                >
                                    <Tag>{tag}</Tag>
                                </Button>
                            }
                        })
                        .collect_view()
                }}
                {move || {
                    (!tags.get().is_empty())
                        .then(|| {
                            view! {
                                <Button
                                    appearance=ButtonAppearance::Subtle
                                    attr:data-testid="memories-clear"
                                    on_click=clear_tags
                                >
                                    "Clear"
                                </Button>
                            }
                        })
                }}
                // The range sits BEFORE Reload with `margin-inline-start:
                // auto`: free space collects before the range, so Reload's
                // left edge stays pinned to the row's right edge regardless
                // of how wide the range text is.
                <span class="memories-range" data-testid="memories-range">{range}</span>
                <span node_ref=row_fallback>
                    <Button
                        class="memories-reload"
                        attr:data-testid="memories-reload"
                        on_click=move |_| refresh.run(())
                    >
                        "Reload"
                    </Button>
                </span>
            </div>
            {move || {
                let has_text = !query.get().trim().is_empty();
                let has_tags = !tags.get().is_empty();
                (has_text && has_tags)
                    .then(|| {
                        view! {
                            <p class="memories-tag-note" data-testid="memories-tag-note">
                                "Tag filter active: the search text is ignored."
                            </p>
                        }
                    })
            }}
            {move || {
                action_error
                    .get()
                    .map(|message| {
                        // MessageBar spreads no attrs in thaw 0.4.8 (F4, step
                        // 4): the wrapper div carries the testid, no class.
                        view! {
                            <div data-testid="memories-action-error">
                                <MessageBar intent=MessageBarIntent::Error>
                                    <MessageBarBody>{message}</MessageBarBody>
                                </MessageBar>
                            </div>
                        }
                    })
            }}
            {move || {
                let current = state.get();
                match (block_kind(&current), current) {
                    (BlockKind::Loading, _) => view! {
                        <StateBlock
                            kind=BlockKind::Loading
                            message="Loading memories…"
                            class="state-loading"
                            testid="memories-loading"
                        />
                    }
                    .into_any(),
                    (BlockKind::Empty, MemoriesView::Empty { total }) => view! {
                        <StateBlock
                            kind=BlockKind::Empty
                            message=memories_empty_copy(total, filter_active())
                            class="state-empty"
                            testid="memories-empty"
                        />
                    }
                    .into_any(),
                    (BlockKind::Error, MemoriesView::Error(message)) => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=message
                            class="state-error"
                            testid="memories-error"
                        />
                    }
                    .into_any(),
                    (_, MemoriesView::Loaded { rows, .. }) => {
                        view! {
                            <ul class="memory-list" data-testid="memories-list">
                                {rows
                                    .into_iter()
                                    .map(|row| {
                                        memory_row(
                                            row,
                                            reload,
                                            action_error,
                                            confirm,
                                            request_delete,
                                            add_tag,
                                            row_fallback,
                                            auth.clone(),
                                        )
                                    })
                                    .collect_view()}
                            </ul>
                            // The pager lives INSIDE the Ready arm (wave 3):
                            // an empty store or a loading/error state must not
                            // render pagination controls for data that is not
                            // on the screen.
                            <div class="memories-pager" data-testid="memories-pager">
                                <Pagination page=page page_count=page_count/>
                            </div>
                        }
                            .into_any()
                    }
                    _ => ().into_any(),
                }
            }}
        </section>
    }
}

// ---------------------------------------------------------------------------
// Tags (W6.7 Step 5)
// ---------------------------------------------------------------------------

/// One `TagInfoDto` of `GET /api/tags`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagInfo {
    pub tag: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub user_email: Option<String>,
    #[serde(default)]
    pub project_path: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub git_repo_url: Option<String>,
}

/// The `{project, user}` payload of `GET /api/tags`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagsPage {
    #[serde(default)]
    pub project: Vec<TagInfo>,
    #[serde(default)]
    pub user: Vec<TagInfo>,
    /// Memory tags ranked by use (older servers omit the key).
    #[serde(default)]
    pub memory_tags: Vec<MemoryTagInfo>,
    /// Distinct memory tags matching the query (before the limit window).
    #[serde(default)]
    pub memory_tag_total: usize,
}

/// One ranked memory tag of `GET /api/tags`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MemoryTagInfo {
    pub tag: String,
    #[serde(default)]
    pub count: u64,
}

/// One rendered tag row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRowView {
    pub tag: String,
    pub display_name: Option<String>,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
}

impl TagRowView {
    /// The best human label: the display name, else the project/user name, else
    /// the raw container tag (never empty).
    pub fn label(&self) -> String {
        self.display_name
            .clone()
            .or_else(|| self.project_name.clone())
            .or_else(|| self.user_name.clone())
            .unwrap_or_else(|| self.tag.clone())
    }
}

/// The Tags screen's render shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagsView {
    Loading,
    Empty,
    Loaded {
        project: Vec<TagRowView>,
        user: Vec<TagRowView>,
        memory_tags: Vec<MemoryTagInfo>,
        memory_tag_total: usize,
    },
    Error(String),
}

/// Map the tags payload onto the render shape.
pub fn tags_view(page: &TagsPage) -> TagsView {
    if page.project.is_empty() && page.user.is_empty() && page.memory_tags.is_empty() {
        return TagsView::Empty;
    }
    let map = |info: &TagInfo| TagRowView {
        tag: info.tag.clone(),
        display_name: info.display_name.clone(),
        project_path: info.project_path.clone(),
        project_name: info.project_name.clone(),
        user_name: info.user_name.clone(),
        user_email: info.user_email.clone(),
    };
    TagsView::Loaded {
        project: page.project.iter().map(map).collect(),
        user: page.user.iter().map(map).collect(),
        memory_tags: page.memory_tags.clone(),
        memory_tag_total: page.memory_tag_total,
    }
}

/// `GET /api/tags`.
pub fn list_tags_spec() -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::ListTags).template)
}

/// One tag group (project or user) with its count.
fn tag_group(title: &'static str, test_id: &'static str, tags: Vec<TagRowView>) -> impl IntoView {
    let count = tags.len();
    view! {
        <section class="tag-group" id=test_id data-testid=test_id>
            <h3>{format!("{title} ({count})")}</h3>
            <ul class="tag-list">
                {tags
                    .into_iter()
                    .map(|tag| {
                        let label = tag.label();
                        let path = tag.project_path.clone().unwrap_or_default();
                        view! {
                            <li class="tag-row" data-testid="tag-row">
                                <span class="tag-label" data-testid="tag-label">{label}</span>
                                <code class="tag-code" data-testid="tag-code">{tag.tag}</code>
                                {(!path.is_empty())
                                    .then(|| {
                                        view! {
                                            <span class="tag-path" data-testid="tag-path">{path}</span>
                                        }
                                    })}
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </section>
    }
}

/// The W6.7 Tags screen.
#[component]
pub fn TagsPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let state = RwSignal::new(TagsView::Loading);

    let reload = Callback::new({
        let auth = auth.clone();
        move |_: ()| {
            let auth = auth.clone();
            state.set(TagsView::Loading);
            leptos::task::spawn_local(async move {
                match api_request::request::<TagsPage>(&list_tags_spec(), &auth).await {
                    Ok(found) => state.set(tags_view(&found)),
                    Err(failure) => state.set(TagsView::Error(failure.to_string())),
                }
            });
        }
    });
    Effect::new(move |_| reload.run(()));

    view! {
        <section class="tags-panel" data-testid="tags-panel">
            <h2>"Tags"</h2>
            <Button
                class="tags-reload"
                attr:data-testid="tags-reload"
                on_click=move |_| reload.run(())
            >
                "Reload"
            </Button>
            {move || {
                match state.get() {
                    TagsView::Loading => view! {
                        <StateBlock
                            kind=BlockKind::Loading
                            message="Loading tags…"
                            class="state-loading"
                            testid="tags-loading"
                        />
                    }
                    .into_any(),
                    TagsView::Empty => view! {
                        <StateBlock
                            kind=BlockKind::Empty
                            message="No tags yet. Add a memory to a project or your profile."
                            class="state-empty"
                            testid="tags-empty"
                        />
                    }
                    .into_any(),
                    TagsView::Loaded { project, user, memory_tags, memory_tag_total } => {
                        let shown = memory_tags.len();
                        view! {
                            {tag_group("Project", "tag-group-project", project)}
                            <section class="tag-group" data-testid="tag-group-memory">
                                <h3>
                                    {format!("Memory tags ({shown} of {memory_tag_total})")}
                                </h3>
                                <Card class="tags-card">
                                    <div class="tags-scroll" id="memory-tags-table" data-testid="memory-tags-table">
                                        <Table>
                                            <TableHeader>
                                                <TableRow>
                                                    <TableHeaderCell>"Tag"</TableHeaderCell>
                                                    <TableHeaderCell>"Memories"</TableHeaderCell>
                                                </TableRow>
                                            </TableHeader>
                                            <TableBody>
                                                {memory_tags
                                                    .into_iter()
                                                    .map(|row| {
                                                        let href = format!(
                                                            "/project-memories?tags={}",
                                                            crate::paths::encode_component(&row.tag),
                                                        );
                                                        view! {
                                                            <TableRow>
                                                                <TableCell>
                                                                    <a class="tags-tag" href=href>{row.tag}</a>
                                                                </TableCell>
                                                                <TableCell>
                                                                    <Badge appearance=BadgeAppearance::Tint>
                                                                        {row.count.to_string()}
                                                                    </Badge>
                                                                </TableCell>
                                                            </TableRow>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </TableBody>
                                        </Table>
                                    </div>
                                </Card>
                            </section>
                            {(!user.is_empty())
                                .then(|| tag_group("User", "tag-group-user", user))}
                        }
                            .into_any()
                    }
                    TagsView::Error(message) => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=message
                            class="state-error"
                            testid="tags-error"
                        />
                    }
                    .into_any(),
                }
            }}
        </section>
    }
}

// ---------------------------------------------------------------------------
// Profile (W6.7 Step 6)
// ---------------------------------------------------------------------------

/// One profile item of `profileData` (upstream `ProfileItem`, camelCase).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileItem {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub frequency: Option<i64>,
    #[serde(default)]
    pub steps: Option<Vec<String>>,
}

/// `profileData` — the three learned sections.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileData {
    #[serde(default)]
    pub preferences: Vec<ProfileItem>,
    #[serde(default)]
    pub patterns: Vec<ProfileItem>,
    #[serde(default)]
    pub workflows: Vec<ProfileItem>,
}

/// `GET /api/user-profile` — ONE struct with optional fields so BOTH the
/// populated `ProfileDto` and the `ProfileMissingDto` answer decode.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    #[serde(default)]
    pub exists: bool,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub user_email: Option<String>,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub last_analyzed_at: Option<String>,
    #[serde(default)]
    pub total_prompts_analyzed: Option<i64>,
    #[serde(default)]
    pub profile_data: Option<ProfileData>,
    /// Only the missing answer carries this.
    #[serde(default)]
    pub message: Option<String>,
}

/// The three rendered profile sections.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProfileSections {
    pub preferences: Vec<ProfileItemView>,
    pub patterns: Vec<ProfileItemView>,
    pub workflows: Vec<ProfileItemView>,
}

/// One rendered profile item.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProfileItemView {
    pub description: String,
    pub category: Option<String>,
    pub confidence: Option<f64>,
    pub frequency: Option<i64>,
    pub steps: Vec<String>,
}

/// The Profile screen's render shape.
#[derive(Debug, Clone, PartialEq)]
pub enum ProfileScreen {
    Loading,
    Missing {
        user_id: String,
        message: String,
    },
    Loaded {
        display_name: String,
        version: i64,
        last_analyzed_at: String,
        sections: ProfileSections,
    },
    Error(String),
}

/// Map the profile payload onto the render shape.
pub fn profile_view(profile: &ProfileView) -> ProfileScreen {
    if !profile.exists {
        return ProfileScreen::Missing {
            user_id: profile.user_id.clone().unwrap_or_default(),
            message: profile
                .message
                .clone()
                .unwrap_or_else(|| "No profile found yet.".to_string()),
        };
    }
    let data = profile.profile_data.clone().unwrap_or_default();
    let map = |item: &ProfileItem| ProfileItemView {
        description: item.description.clone(),
        category: item.category.clone(),
        confidence: item.confidence,
        frequency: item.frequency,
        steps: item.steps.clone().unwrap_or_default(),
    };
    ProfileScreen::Loaded {
        display_name: profile.display_name.clone().unwrap_or_default(),
        version: profile.version.unwrap_or_default(),
        last_analyzed_at: profile.last_analyzed_at.clone().unwrap_or_default(),
        sections: ProfileSections {
            preferences: data.preferences.iter().map(map).collect(),
            patterns: data.patterns.iter().map(map).collect(),
            workflows: data.workflows.iter().map(map).collect(),
        },
    }
}

/// `GET /api/user-profile` for the composed identity.
pub fn get_user_profile_spec() -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::UserProfile).template)
}

/// `GET /api/user-profile?userId=…` for one chosen identity.
///
/// The identity travels as a QUERY value, never as a path segment: it is a
/// selector bound by the handler, and `build_url` percent-encodes it (an email
/// with `@` becomes `%40`).
pub fn get_user_profile_spec_for(user_id: &str) -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::UserProfile).template).with_query("userId", user_id)
}

/// `GET /api/user-profiles` — the identity roster (issue 115).
pub fn list_user_profiles_spec() -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::ListUserProfiles).template)
}

/// One row of the identity roster, as `GET /api/user-profiles` sends it.
///
/// Identity-level fields only: the route never carries `profileData`, so a
/// roster read cannot become a second profile-payload path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRosterItem {
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub total_prompts_analyzed: i64,
    #[serde(default)]
    pub last_analyzed_at: String,
    /// Whether this row is the identity the server composed.
    #[serde(default)]
    pub is_default: bool,
}

/// Which identity control the profile page renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityControl {
    /// One stored identity, and it is the composed one: nothing to choose.
    Hidden,
    /// Several identities, or none of them the composed one: offer the picker.
    Picker {
        options: Vec<ProfileRosterItem>,
        // The composed identity when the roster carries it; `None` renders the
        // "— choose an identity —" placeholder. Never defaulted to the first
        // row (D-3: no silent substitution).
        selected: Option<String>,
    },
}

/// The identity control for a roster and the composed identity.
///
/// `Hidden` iff the roster is non-empty, holds exactly one row, and that row is
/// the composed identity. Every other shape is a `Picker`, whose `selected` is
/// the composed identity only when the roster actually carries it.
pub fn profile_identity_control(
    roster: &[ProfileRosterItem],
    default_user_id: &str,
) -> IdentityControl {
    let selected = roster
        .iter()
        .find(|row| row.user_id == default_user_id)
        .map(|row| row.user_id.clone());
    if roster.len() == 1 && selected.is_some() {
        return IdentityControl::Hidden;
    }
    IdentityControl::Picker {
        options: roster.to_vec(),
        selected,
    }
}

/// One profile section list.
fn profile_section(
    title: &'static str,
    test_id: &'static str,
    items: Vec<ProfileItemView>,
) -> impl IntoView {
    let count = items.len();
    view! {
        <section class="profile-section" data-testid=test_id>
            <h3>{format!("{title} ({count})")}</h3>
            <ul class="profile-items">
                {items
                    .into_iter()
                    .map(|item| {
                        let meta = item
                            .category
                            .clone()
                            .unwrap_or_else(|| "uncategorised".to_string());
                        let steps = item.steps.join(" → ");
                        view! {
                            <li class="profile-item" data-testid="profile-item">
                                <span class="profile-description" data-testid="profile-description">
                                    {item.description}
                                </span>
                                <span class="profile-category" data-testid="profile-category">
                                    {meta}
                                </span>
                                {(!steps.is_empty())
                                    .then(|| {
                                        view! {
                                            <span class="profile-steps" data-testid="profile-steps">
                                                {steps}
                                            </span>
                                        }
                                    })}
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </section>
    }
}

/// The W6.7 Profile screen.
///
/// Issue 115: the panel offers every stored identity instead of assuming one.
/// A single-identity install renders exactly what it rendered before plus one
/// muted identity line; a root that holds several identities (or none of them
/// the composed one) renders a picker and never substitutes a row for the
/// composed identity.
#[component]
pub fn ProfilePanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let state = RwSignal::new(ProfileScreen::Loading);
    // The identity the rendered answer belongs to (the server's `userId`).
    let identity = RwSignal::new(String::new());
    let control = RwSignal::new(IdentityControl::Hidden);
    let chosen = RwSignal::new(None::<String>);

    // `None` asks for the composed identity (no `userId` query); `Some(id)` asks
    // for that identity explicitly.
    let load_profile = Callback::new({
        let auth = auth.clone();
        move |user_id: Option<String>| {
            let auth = auth.clone();
            state.set(ProfileScreen::Loading);
            leptos::task::spawn_local(async move {
                let spec = match user_id.as_deref() {
                    Some(id) => get_user_profile_spec_for(id),
                    None => get_user_profile_spec(),
                };
                match api_request::request::<ProfileView>(&spec, &auth).await {
                    Ok(found) => {
                        identity.set(found.user_id.clone().unwrap_or_default());
                        state.set(profile_view(&found));
                    }
                    Err(failure) => state.set(ProfileScreen::Error(failure.to_string())),
                }
            });
        }
    });

    // Reload keeps the current selection: a refresh of "this identity" must not
    // silently walk back to the composed one.
    let reload = Callback::new(move |_: ()| load_profile.run(chosen.get_untracked()));

    // One roster read on mount decides the control, then one profile read.
    Effect::new(move |_| {
        let auth = auth.clone();
        leptos::task::spawn_local(async move {
            let roster =
                api_request::request::<Vec<ProfileRosterItem>>(&list_user_profiles_spec(), &auth)
                    .await;
            // A roster read failure is NOT a profile failure: the page still
            // answers the composed identity, it just cannot offer a picker.
            let Ok(roster) = roster else {
                load_profile.run(None);
                return;
            };
            let default_user_id = roster
                .iter()
                .find(|row| row.is_default)
                .map(|row| row.user_id.clone())
                .unwrap_or_default();
            let resolved = profile_identity_control(&roster, &default_user_id);
            let initial = match &resolved {
                IdentityControl::Hidden => None,
                IdentityControl::Picker { selected, .. } => selected.clone(),
            };
            chosen.set(initial.clone());
            control.set(resolved);
            load_profile.run(initial);
        });
    });

    let on_select = move |event: web_sys::Event| {
        let value = event_target_value(&event);
        if value.is_empty() {
            return;
        }
        chosen.set(Some(value.clone()));
        load_profile.run(Some(value));
    };

    view! {
        <section class="profile-panel" data-testid="profile-panel">
            <h2>"User profile"</h2>
            <p class="profile-identity" data-testid="profile-identity">
                "identity: " <code>{move || identity.get()}</code>
            </p>
            {move || match control.get() {
                IdentityControl::Hidden => ().into_any(),
                IdentityControl::Picker { options, selected } => {
                    view! {
                        <label class="profile-identity-label" for="profile-identity-select">
                            "Identity"
                        </label>
                        <select
                            id="profile-identity-select"
                            class="profile-identity-select"
                            data-testid="profile-identity-select"
                            on:change=on_select
                        >
                            <option value="" prop:selected=selected.is_none() disabled=true>
                                "— choose an identity —"
                            </option>
                            {options
                                .into_iter()
                                .map(|row| {
                                    let is_selected = selected.as_deref() == Some(row.user_id.as_str());
                                    let label = if row.display_name.trim().is_empty() {
                                        row.user_id.clone()
                                    } else {
                                        format!("{} — {} prompts", row.display_name, row.total_prompts_analyzed)
                                    };
                                    view! {
                                        <option value=row.user_id.clone() prop:selected=is_selected>
                                            {label}
                                        </option>
                                    }
                                })
                                .collect_view()}
                        </select>
                    }
                        .into_any()
                }
            }}
            <Button
                class="profile-reload"
                attr:data-testid="profile-reload"
                on_click=move |_| reload.run(())
            >
                "Reload"
            </Button>
            {move || {
                match state.get() {
                    ProfileScreen::Loading => view! {
                        <StateBlock
                            kind=BlockKind::Loading
                            message="Loading profile…"
                            class="state-loading"
                            testid="profile-loading"
                        />
                    }
                    .into_any(),
                    ProfileScreen::Missing { user_id, message } => {
                        view! {
                            <div class="profile-missing" data-testid="profile-missing">
                                <p>{message}</p>
                                <p class="profile-user">
                                    "User: " <code data-testid="profile-user-id">{user_id}</code>
                                </p>
                            </div>
                        }
                            .into_any()
                    }
                    ProfileScreen::Loaded {
                        display_name,
                        version,
                        last_analyzed_at,
                        sections,
                    } => {
                        view! {
                            <div class="profile-meta" data-testid="profile-meta">
                                <span class="profile-name" data-testid="profile-name">
                                    {display_name}
                                </span>
                                <span class="profile-version" data-testid="profile-version">
                                    {format!("version {version}")}
                                </span>
                                <span class="profile-analyzed" data-testid="profile-analyzed">
                                    {format!("last analyzed {last_analyzed_at}")}
                                </span>
                            </div>
                            {profile_section(
                                "Preferences",
                                "profile-preferences",
                                sections.preferences,
                            )}
                            {profile_section("Patterns", "profile-patterns", sections.patterns)}
                            {profile_section("Workflows", "profile-workflows", sections.workflows)}
                        }
                            .into_any()
                    }
                    ProfileScreen::Error(message) => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=message
                            class="state-error"
                            testid="profile-error"
                        />
                    }
                    .into_any(),
                }
            }}
        </section>
    }
}

// ---------------------------------------------------------------------------
// Settings (W6.7 Step 7)
// ---------------------------------------------------------------------------

/// The BARE `GET /api/health` envelope (`{"success":true,"status":"ok",
/// "authEnabled":…}` — no `data` wrapper).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthStatus {
    pub success: bool,
    pub status: String,
    #[serde(default)]
    pub auth_enabled: bool,
}

/// The `byScope` object of `GET /api/stats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ByScopeView {
    #[serde(default)]
    pub user: u64,
    #[serde(default)]
    pub project: u64,
}

/// One shard row of `GET /api/stats` (upstream `StatsShard`; camelCase, every
/// field defaulted so older or partial payloads still decode).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShardStatsView {
    #[serde(default)]
    pub shard_id: Option<i64>,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub scope_hash: String,
    #[serde(default)]
    pub shard_index: u32,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub file_exists: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub registered_vector_count: u64,
    #[serde(default)]
    pub memory_count: u64,
    #[serde(default)]
    pub oldest_created_at: Option<String>,
    #[serde(default)]
    pub newest_created_at: Option<String>,
    #[serde(default)]
    pub duplicate_tag_count: u64,
    #[serde(default)]
    pub error: Option<String>,
    /// Our addition: the resolved project name, bare directory name only.
    #[serde(default)]
    pub project_name: Option<String>,
}

/// One day of the 14-day daily series (upstream `StatsDaily`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyStatsView {
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub captures: u64,
    #[serde(default)]
    pub capture_skipped: u64,
    #[serde(default)]
    pub profile_injections: u64,
    #[serde(default)]
    pub compaction_injections: u64,
    #[serde(default)]
    pub errors: BTreeMap<String, u64>,
}

/// The profile array counts (upstream `ProfileStats.counts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileCountsView {
    #[serde(default)]
    pub preferences: u64,
    #[serde(default)]
    pub patterns: u64,
    #[serde(default)]
    pub workflows: u64,
}

/// The GENERATED card's label: an ISO-8601 instant shortened to
/// `YYYY-MM-DD HH:MM`. Anything without a `'T'`, or with a time part shorter
/// than five characters, is passed through untouched rather than guessed at.
///
/// This is a display truncation — seconds and milliseconds leave the visible
/// label (recorded, not hidden); the full instant stays reachable via the
/// element's `title`.
pub fn generated_label(generated_at: &str) -> String {
    if generated_at.is_empty() {
        return "—".to_string();
    }
    let Some((date, time)) = generated_at.split_once('T') else {
        return generated_at.to_string();
    };
    if time.len() < 5 {
        return generated_at.to_string();
    }
    format!("{date} {}", &time[..5])
}

/// `3 preferences · 5 patterns · 2 workflows` — the three counts on one line.
pub fn profile_counts_line(counts: &ProfileCountsView) -> String {
    format!(
        "{} preferences · {} patterns · {} workflows",
        counts.preferences, counts.patterns, counts.workflows
    )
}

/// The profile summary section (upstream `ProfileStats`) — counts only, never
/// the profile contents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileStatsView {
    #[serde(default)]
    pub exists: bool,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default)]
    pub counts: Option<ProfileCountsView>,
    #[serde(default)]
    pub last_analyzed_at: Option<String>,
    #[serde(default)]
    pub total_prompts_analyzed: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

/// The `GET /api/stats` data payload.
///
/// The diagnostic sections are `#[serde(default)]` (upstream marks them
/// optional: "older or partially available responses can omit diagnostic
/// sections"), so a legacy `{total, byScope, byType, generatedAt}` payload
/// decodes with empty defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsView {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub by_scope: ByScopeView,
    #[serde(default)]
    pub by_type: BTreeMap<String, u64>,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub shards: Vec<ShardStatsView>,
    #[serde(default)]
    pub profile: Option<ProfileStatsView>,
    #[serde(default)]
    pub daily: Vec<DailyStatsView>,
    #[serde(default)]
    pub daily_error: Option<String>,
}

/// Upstream `StatsView.svelte` L43–50: scope ascending, then memory count
/// descending, then shard index ascending.
pub fn sorted_shards(shards: &[ShardStatsView]) -> Vec<ShardStatsView> {
    let mut sorted = shards.to_vec();
    sorted.sort_by(|left, right| {
        left.scope
            .cmp(&right.scope)
            .then(right.memory_count.cmp(&left.memory_count))
            .then(left.shard_index.cmp(&right.shard_index))
    });
    sorted
}

/// Upstream L51–53: the tallest daily counter, at least 1 (the bar-width
/// division base never zeroes).
pub fn daily_peak(daily: &[DailyStatsView]) -> u64 {
    daily
        .iter()
        .flat_map(|day| {
            [
                day.captures,
                day.capture_skipped,
                day.profile_injections,
                day.compaction_injections,
            ]
        })
        .max()
        .unwrap_or(0)
        .max(1)
}

/// Upstream L55–59: buckets with a positive count, sorted by bucket name.
pub fn error_buckets(day: &DailyStatsView) -> Vec<(String, u64)> {
    let mut buckets: Vec<(String, u64)> = day
        .errors
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(bucket, count)| (bucket.clone(), *count))
        .collect();
    buckets.sort_by(|left, right| left.0.cmp(&right.0));
    buckets
}

/// Upstream L105: the active-shards card counts `isActive` flags only.
pub fn active_shard_count(shards: &[ShardStatsView]) -> usize {
    shards.iter().filter(|shard| shard.is_active).count()
}

/// The errors badge total: the SUM over the buckets, not their first entry.
pub fn buckets_total(buckets: &[(String, u64)]) -> u64 {
    buckets.iter().map(|(_, count)| count).sum()
}

/// The Settings screen's render shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsScreen {
    Loading,
    Loaded {
        status: String,
        auth_enabled: bool,
        total: u64,
        by_user: u64,
        by_project: u64,
        by_type: BTreeMap<String, u64>,
    },
    Error(String),
}

/// `GET /api/health`.
pub fn health_spec() -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::Health).template)
}

/// `GET /api/stats`.
pub fn stats_spec() -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::Stats).template)
}

/// Decode the BARE health envelope.
///
/// `/api/health` has no `data` key, while [`api_request::request`] requires one
/// on every 2xx, so the screen reads the bare body here (the
/// [`crate::screens::delete_outcome`] pattern). The message is fixed: no body
/// byte is ever surfaced.
pub fn health_outcome(status: u16, bytes: &[u8]) -> Result<HealthStatus, ApiError> {
    let health: HealthStatus = serde_json::from_slice(bytes).map_err(|_| ApiError::Malformed)?;
    if (200..300).contains(&status) && health.success {
        return Ok(health);
    }
    Err(ApiError::server(status, "health check failed"))
}

/// Fetch the health envelope through the shared seam.
pub async fn health(auth: &AuthContext) -> Result<HealthStatus, ApiError> {
    let (status, bytes) = fetch_status_and_bytes(&health_spec(), auth).await?;
    health_outcome(status, &bytes)
}

/// Map the health + stats pair onto the render shape.
pub fn settings_view(health: &HealthStatus, stats: &StatsView) -> SettingsScreen {
    if !health.success {
        return SettingsScreen::Error("health check failed".to_string());
    }
    SettingsScreen::Loaded {
        status: health.status.clone(),
        auth_enabled: health.auth_enabled,
        total: stats.total,
        by_user: stats.by_scope.user,
        by_project: stats.by_scope.project,
        by_type: stats.by_type.clone(),
    }
}

// ---------------------------------------------------------------------------
// Stats (this wave)
// ---------------------------------------------------------------------------

/// The stats screen's render shape: the fetch state machine. Like upstream's
/// `createStatsStore`, a failed refresh keeps the last snapshot visible.
#[derive(Debug, Clone, PartialEq)]
pub enum StatsScreen {
    Loading,
    Loaded(StatsView),
    Failed {
        message: String,
        last: Option<StatsView>,
    },
}

/// Fetch `GET /api/stats` through the shared seam (the stats envelope carries
/// `data`, so no bare-body decoder is needed).
async fn stats_data(auth: &AuthContext) -> Result<StatsView, ApiError> {
    api_request::request::<StatsView>(&stats_spec(), auth).await
}

/// The `—` cell for an absent timestamp (upstream `date(value)`).
fn stats_date_or_dash(value: Option<&String>) -> String {
    value.map_or_else(|| "—".to_string(), |stamp| stamp.clone())
}

/// The overview cards, the daily table and the shards table (upstream
/// `StatsView.svelte`'s render logic, English-only — D8: no i18n layer in
/// this UI; upstream's ~240 keys are a named follow-up).
fn stats_overview(stats: &StatsView, active_shards: usize) -> AnyView {
    let profile_cell = match stats.profile.as_ref() {
        Some(profile) if profile.error.is_some() => {
            let error = profile.error.clone().unwrap_or_default();
            view! {
                <p class="stats-profile-warning">"Profile unavailable"</p>
                <p class="stats-profile-error">{error}</p>
            }
            .into_any()
        }
        None => view! { <p class="stats-profile-warning">"Profile unavailable"</p> }.into_any(),
        Some(profile) if !profile.exists => {
            view! { <p class="stats-profile-empty">"No profile yet"</p> }.into_any()
        }
        Some(profile) => {
            let counts = profile.counts.as_ref().map(|counts| {
                view! {
                    <p class="stats-profile-counts">{profile_counts_line(counts)}</p>
                }
            });
            let prompts = profile
                .total_prompts_analyzed
                .map(|total| view! { <p class="stats-profile-prompts">{format!("Prompts analyzed: {total}")}</p> });
            view! {
                <p class="stats-profile-version">
                    {format!("Version {}", profile.version.map_or("—".to_string(), |v| v.to_string()))}
                </p>
                <p class="stats-profile-analyzed">
                    {format!("Last analyzed: {}", stats_date_or_dash(profile.last_analyzed_at.as_ref()))}
                </p>
                {counts}
                {prompts}
            }
                .into_any()
        }
    };

    let generated = if stats.generated_at.is_empty() {
        "—".to_string()
    } else {
        stats.generated_at.clone()
    };

    let total = stats.total;
    let scope_meta = format!(
        "user {} · project {}",
        stats.by_scope.user, stats.by_scope.project
    );
    let shards_len = stats.shards.len();
    // The full instant lives on the element's `title`; the visible label is
    // the shortened form. The local binding is required: `title=` cannot take
    // an expression over the borrowed argument (E0521 borrowed data escapes).
    let generated_title = stats.generated_at.clone();

    view! {
        <section class="stats-overview" aria-label="Stats overview">
            <Card class="stats-card" attr:data-testid="stats-card-total">
                <h3>"Total memories"</h3>
                <p class="stats-card-value">{total}</p>
                <p class="stats-card-meta">{scope_meta}</p>
            </Card>
            <Card class="stats-card" attr:data-testid="stats-card-shards">
                <h3>"Active shards"</h3>
                <p class="stats-card-value">{active_shards}</p>
                <p class="stats-card-meta">{format!("{} shards total", shards_len)}</p>
            </Card>
            <Card class="stats-card" attr:data-testid="stats-card-profile">
                <h3>"Profile"</h3>
                {profile_cell}
            </Card>
            <Card class="stats-card" attr:data-testid="stats-card-generated">
                <h3>"Generated"</h3>
                <p class="stats-card-value stats-generated" title=generated_title>
                    {generated_label(&generated)}
                </p>
                <p class="stats-card-meta">"Snapshot of this answer"</p>
            </Card>
        </section>
    }
    .into_any()
}

/// The 14-day daily table: one row per day, native `progress` bars whose max
/// is the common [`daily_peak`], error buckets collapsible per row.
fn stats_daily_table(daily: &[DailyStatsView]) -> AnyView {
    if daily.is_empty() {
        return view! { <p class="stats-empty">"No activity recorded"</p> }.into_any();
    }
    let peak = daily_peak(daily);
    let rows: Vec<_> = daily
        .iter()
        .map(|day| {
            let buckets = error_buckets(day);
            let errors_cell = if buckets.is_empty() {
                view! { <span class="stats-no-errors">"no errors"</span> }.into_any()
            } else {
                let total = buckets_total(&buckets);
                let items: Vec<_> = buckets
                    .into_iter()
                    .map(|(bucket, count)| {
                        view! { <li class="stats-bucket">{format!("{bucket} ×{count}")}</li> }
                    })
                    .collect();
                let open = RwSignal::new(false);
                let button_ref = ComponentRef::<ButtonRef>::default();
                view! {
                    <Popover
                        class="stats-errors-surface"
                        trigger_type=PopoverTriggerType::Click
                        position=PopoverPosition::LeftStart
                        on_open=move || open.set(true)
                        on_close=move || open.set(false)
                    >
                        <PopoverTrigger slot>
                            <Button
                                comp_ref=button_ref
                                appearance=ButtonAppearance::Subtle
                                size=Signal::derive(|| ButtonSize::Small)
                                button_type=ButtonType::Button
                                class="stats-errors-trigger"
                                attr:data-testid="stats-errors-trigger"
                                attr:aria-expanded=move || open.get().to_string()
                                on:keydown=move |event: leptos::ev::KeyboardEvent| {
                                    // thaw 0.4.8 has no Escape path and
                                    // exposes no close handle; the trigger's
                                    // own click is the only way to flip the
                                    // internal flag. The let-chain is
                                    // required: nesting the `if let` inside
                                    // the `if` trips collapsible_if.
                                    if event.key() == "Escape"
                                        && open.get_untracked()
                                        && let Some(button) = button_ref.get_untracked()
                                    {
                                        button.click();
                                    }
                                }
                            >
                                <Badge appearance=BadgeAppearance::Tint color=BadgeColor::Warning>
                                    {total}
                                </Badge>
                            </Button>
                        </PopoverTrigger>
                        <div data-testid="stats-errors-popover"><ul>{items}</ul></div>
                    </Popover>
                }
                .into_any()
            };
            let row_cells = [
                ("Captures", day.captures),
                ("Skipped", day.capture_skipped),
                ("Profile", day.profile_injections),
                ("Compaction", day.compaction_injections),
            ];
            let cells: Vec<_> = row_cells
                .into_iter()
                .map(|(label, count)| {
                    let name = format!("{} {label}", day.date);
                    view! {
                        <TableCell class="stats-counter">
                            <span class="stats-count">{count}</span>
                            <ProgressBar
                                class="stats-progress"
                                value={count as f64}
                                max={Signal::from(peak as f64)}
                                attr:aria-label=name
                            />
                        </TableCell>
                    }
                })
                .collect();
            // E0521 guard: thaw's `Children` is `Box<dyn FnOnce() -> AnyView + 'static>`,
            // so nothing borrowing `daily` may sit inside a thaw component's children.
            let date = day.date.clone();
            view! {
                <TableRow class="stats-day">
                    <th scope="row">{date}</th>
                    {cells}
                    <TableCell class="stats-errors-cell">{errors_cell}</TableCell>
                </TableRow>
            }
        })
        .collect();

    view! {
        <Table class="stats-daily" attr:data-testid="stats-daily-table">
            <TableHeader>
                <TableRow>
                    <th scope="col">"Date"</th>
                    <th scope="col">"Captures"</th>
                    <th scope="col">"Skipped"</th>
                    <th scope="col">"Profile"</th>
                    <th scope="col">"Compaction"</th>
                    <th scope="col">"Errors"</th>
                </TableRow>
            </TableHeader>
            <TableBody>{rows}</TableBody>
        </Table>
    }
    .into_any()
}

/// The Scope cell's second line: the shard's project name when the store
/// carries one, else the 8-char scope hash, else an em dash.
pub fn shard_scope_label(shard: &ShardStatsView) -> String {
    let name = shard
        .project_name
        .as_deref()
        .map(str::trim)
        .and_then(|raw| raw.rsplit(['/', '\\']).find(|segment| !segment.is_empty()));
    match name {
        Some(name) => name.to_string(),
        None => {
            let hash = shard.scope_hash.chars().take(8).collect::<String>();
            if hash.is_empty() {
                "—".to_string()
            } else {
                hash
            }
        }
    }
}

/// The shards table, [`sorted_shards`] order: scope, file, vectors, dates,
/// duplicates and the per-shard error.
fn stats_shards_table(shards: &[ShardStatsView]) -> AnyView {
    if shards.is_empty() {
        return view! { <p class="stats-empty">"No shards registered"</p> }.into_any();
    }
    let rows: Vec<_> = sorted_shards(shards)
        .into_iter()
        .map(|shard| {
            let scope_label = shard_scope_label(&shard);
            let file_state = if shard.file_exists { "present" } else { "missing" };
            let active = if shard.is_active { "active" } else { "inactive" };
            let mismatch = (shard.memory_count != shard.registered_vector_count).then(|| {
                view! { <p class="stats-mismatch">"count mismatch"</p> }
            });
            let error = shard.error.clone().map(|error| {
                view! { <p class="stats-shard-error">{error}</p> }
            });
            view! {
                <TableRow class="stats-shard-row">
                    <TableCell>
                        <p>{shard.scope.clone()}</p>
                        <p class="stats-hash">{scope_label}</p>
                    </TableCell>
                    <TableCell>
                        <p>{shard.file_name.clone()}</p>
                        <p class={if shard.file_exists { "stats-file-ok" } else { "stats-file-missing" }}>
                            {file_state}
                        </p>
                        {error}
                    </TableCell>
                    <TableCell>{shard.shard_index}</TableCell>
                    <TableCell>{active}</TableCell>
                    <TableCell>
                        {format!("{} / {}", shard.memory_count, shard.registered_vector_count)}
                        {mismatch}
                    </TableCell>
                    <TableCell>
                        <p>{format!("oldest: {}", stats_date_or_dash(shard.oldest_created_at.as_ref()))}</p>
                        <p>{format!("newest: {}", stats_date_or_dash(shard.newest_created_at.as_ref()))}</p>
                    </TableCell>
                    <TableCell>{shard.duplicate_tag_count}</TableCell>
                </TableRow>
            }
        })
        .collect();

    view! {
        <Table class="stats-shards" attr:data-testid="stats-shards-table">
            <TableHeader>
                <TableRow>
                    <th scope="col">"Scope"</th>
                    <th scope="col">"File"</th>
                    <th scope="col">"Index"</th>
                    <th scope="col">"Status"</th>
                    <th scope="col">"Memories / vectors"</th>
                    <th scope="col">"Dates"</th>
                    <th scope="col">"Duplicate tags"</th>
                </TableRow>
            </TableHeader>
            <TableBody>{rows}</TableBody>
        </Table>
    }
    .into_any()
}

/// The loaded body: overview cards, the dailyError alert, the daily table and
/// the shards table.
fn stats_loaded_view(stats: &StatsView) -> AnyView {
    let active_shards = active_shard_count(&stats.shards);
    let daily_error = stats.daily_error.clone().map(|daily_error| {
        view! { <p class="stats-daily-error">{format!("Daily series error: {daily_error}")}</p> }
    });
    view! {
        {stats_overview(stats, active_shards)}
        {daily_error}
        <section class="stats-section" aria-label="Daily activity">
            <h3>"Daily activity (14 days)"</h3>
            <div class="stats-daily-scroll">{stats_daily_table(&stats.daily)}</div>
        </section>
        <section class="stats-section" aria-label="Shards">
            <h3>"Shards"</h3>
            <div
                class="stats-shards-region"
                role="region"
                tabindex="0"
                aria-label="Shard diagnostics"
            >
                {stats_shards_table(&stats.shards)}
            </div>
        </section>
    }
    .into_any()
}

/// The stats screen: `GET /api/stats` decoded into [`StatsView`], with a
/// manual reload and the last snapshot kept on error.
#[component]
pub fn StatsPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let state = RwSignal::new(StatsScreen::Loading);

    let reload = Callback::new({
        let auth = auth.clone();
        move |_: ()| {
            let auth = auth.clone();
            let previous = state.get_untracked();
            leptos::task::spawn_local(async move {
                match stats_data(&auth).await {
                    Ok(stats) => state.set(StatsScreen::Loaded(stats)),
                    Err(failure) => {
                        let last = match previous {
                            StatsScreen::Loaded(stats) => Some(stats),
                            StatsScreen::Failed { last, .. } => last,
                            StatsScreen::Loading => None,
                        };
                        state.set(StatsScreen::Failed {
                            message: failure.to_string(),
                            last,
                        });
                    }
                }
            });
        }
    });
    Effect::new(move |_| reload.run(()));

    view! {
        <section class="stats-panel" data-testid="stats-panel">
            <h2>"Stats"</h2>
            <Button
                class="stats-reload"
                attr:data-testid="stats-reload"
                on_click=move |_| reload.run(())
            >
                "Reload"
            </Button>
            {move || match state.get() {
                StatsScreen::Loading => view! {
                    <StateBlock
                        kind=BlockKind::Loading
                        message="Loading stats…"
                        class="state-loading"
                        testid="stats-loading"
                    />
                }
                .into_any(),
                StatsScreen::Loaded(stats) => stats_loaded_view(&stats),
                StatsScreen::Failed { message, last } => {
                    let stale = last.is_some().then(|| {
                        view! {
                            <p class="stats-stale" data-testid="stats-stale">
                                "Showing the last successful snapshot."
                            </p>
                        }
                    });
                    let body = last.map(|stats| stats_loaded_view(&stats));
                    view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=message
                            class="state-error"
                            testid="stats-error"
                        />
                        {stale}
                        {body}
                    }
                    .into_any()
                }
            }}
        </section>
    }
}

// ---------------------------------------------------------------------------
// Maintenance (issue 42 / W8.4)
// ---------------------------------------------------------------------------

/// `POST /api/cleanup`.
///
/// Bodyless by design: the server owns the retention window and the scope of
/// the sweep, so the client sends nothing to interpret.
pub fn cleanup_spec() -> RequestSpec {
    RequestSpec::post(endpoint(EndpointId::Cleanup).template)
}

/// `GET /api/cleanup/status` (issue 141): the maintenance section's read of the
/// automatic sweep's four facts. Bodyless by design, like its POST sibling:
/// the server owns the answer, the client only asks for it.
pub fn cleanup_status_spec() -> RequestSpec {
    RequestSpec::get(endpoint(EndpointId::CleanupStatus).template)
}

/// The four facts the status endpoint answers (issue 41's wire DTO, mirrored).
///
/// Every non-`Option` field is **required**: no `#[serde(default)]` anywhere,
/// so a partial body classifies as a malformed answer instead of rendering a
/// zero the server never sent. The one deliberate `Option` is `last_run_ms` —
/// an absent stamp decodes `None` and renders "never" (`dto.rs:633-634` makes
/// the server serialize absent as `null`; explicit `null` and absent decode
/// alike, the same mechanism `test_stats_view_defaults_a_legacy_payload` pins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupAutoStatus {
    pub enabled: bool,
    pub interval_seconds: u64,
    pub last_run_ms: Option<i64>,
    pub running: bool,
}

/// What one `/api/cleanup/status` answer classified as.
///
/// `Unavailable` (the `501` build) is informational; only `Failed` means the
/// endpoint could not answer at all. "Endpoint said disabled" is
/// `Answered { enabled: false }` — a real answer, never folded into
/// `Unavailable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupAutoOutcome {
    Answered(CleanupAutoStatus),
    Unavailable,
    Failed(String),
}

/// The "last run" cell: `never` for an absent stamp, otherwise the browser's
/// local rendering of the epoch-milliseconds instant. `None` is `never`, never
/// the epoch: an absent stamp must not read as a run in 1970.
pub fn cleanup_last_run_label(last_run_ms: Option<i64>) -> String {
    match last_run_ms {
        None => "never".to_string(),
        Some(ms) => js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64))
            .to_locale_string("default", &wasm_bindgen::JsValue::UNDEFINED)
            .into(),
    }
}

/// Classify one `/api/cleanup/status` answer.
///
/// Mirrors [`cleanup_outcome`]'s D-2 pattern: `501` is checked **first**,
/// before a single body byte is decoded (the documented degraded-server answer
/// can arrive with any body — a proxy page must never render). A `2xx`
/// success envelope decodes to [`CleanupAutoOutcome::Answered`]; every other
/// status or a malformed body maps to [`CleanupAutoOutcome::Failed`] with a
/// bounded message.
pub fn cleanup_auto_outcome(status: u16, bytes: &[u8]) -> CleanupAutoOutcome {
    if status == 501 {
        return CleanupAutoOutcome::Unavailable;
    }
    match parse_envelope::<CleanupAutoStatus>(status, bytes) {
        Ok(answer) => CleanupAutoOutcome::Answered(answer),
        Err(failure) => CleanupAutoOutcome::Failed(failure.to_string()),
    }
}

/// The cleanup report as the web UI reads it (issue 39); the server also sends
/// `inboxDeadRetained` (issue 32), which this struct ignores.
///
/// Every field is **required** on purpose: no `#[serde(default)]` anywhere, so
/// a partial or `null` body classifies as a malformed response instead of
/// rendering a zero the server never sent (D-3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupReport {
    pub deleted_count: u64,
    pub user_count: u64,
    pub project_count: u64,
    pub prompts_deleted: u64,
    pub protected_memories_skipped: u64,
}

/// What one cleanup run answered.
///
/// `Unavailable` (the `501` build) and `Refused` (a `200 success:false`
/// business decision) are outcomes, not failures — only `Failed` means the
/// screen could not get an answer at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcome {
    Ran(CleanupReport),
    Refused(String),
    Unavailable,
    Failed(String),
}

/// Classify one `/api/cleanup` answer.
///
/// `501` is checked **first**, before a single body byte is decoded: the
/// documented degraded-server answer can arrive with any body (a proxy page, a
/// truncated response) and must still render as unavailable rather than as the
/// permanent error a generic `ApiError::Server { status: 501 }` would produce
/// (D-2). A `2xx` failure envelope is a business refusal, not an error (D-5);
/// everything else keeps the existing health/stats wording.
pub fn cleanup_outcome(status: u16, bytes: &[u8]) -> CleanupOutcome {
    if status == 501 {
        return CleanupOutcome::Unavailable;
    }
    match parse_envelope::<CleanupReport>(status, bytes) {
        Ok(report) => CleanupOutcome::Ran(report),
        Err(ApiError::Server {
            status: 200..=299,
            message,
        }) => CleanupOutcome::Refused(message),
        Err(failure) => CleanupOutcome::Failed(failure.to_string()),
    }
}

/// The Maintenance section's arming / in-flight state.
///
/// `last` survives re-arming so the previous report stays readable; it is
/// replaced only by the next finished run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupState {
    pub armed: bool,
    pub running: bool,
    pub last: Option<CleanupOutcome>,
}

/// The user's intent on the section's two buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupAction {
    Arm,
    Cancel,
    Confirm,
}

/// Everything that can move [`CleanupState`] forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupEvent {
    Action(CleanupAction),
    Finished(CleanupOutcome),
}

/// One reducer step: the next state, plus whether to start a server run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupStep {
    pub state: CleanupState,
    pub run: bool,
}

/// The reducer for the maintenance section.
///
/// Total and side-effect free. `run` is true **iff** the event is
/// `Action(Confirm)` from an armed, non-running state — the single transition
/// that may reach the network. Arming, cancelling, a queued click while a run is
/// in flight and every `Finished` outcome all return `run == false`, so no
/// mount, reload or polling path can start a cleanup.
/// `last` is preserved by every `Action` and overwritten only by `Finished`.
pub fn cleanup_next(state: &CleanupState, event: CleanupEvent) -> CleanupStep {
    let mut next = state.clone();
    let mut run = false;
    match event {
        CleanupEvent::Action(CleanupAction::Arm) => {
            if !next.running {
                next.armed = true;
            }
        }
        CleanupEvent::Action(CleanupAction::Cancel) => {
            if !next.running {
                next.armed = false;
            }
        }
        CleanupEvent::Action(CleanupAction::Confirm) => {
            if next.armed && !next.running {
                next.armed = false;
                next.running = true;
                run = true;
            }
        }
        CleanupEvent::Finished(outcome) => {
            next.armed = false;
            next.running = false;
            next.last = Some(outcome);
        }
    }
    CleanupStep { state: next, run }
}

/// The three shapes the section's single action can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupStatus {
    Idle,
    Armed,
    Running,
}

/// Which button shape the section is in.
pub fn cleanup_status(state: &CleanupState) -> CleanupStatus {
    if state.running {
        CleanupStatus::Running
    } else if state.armed {
        CleanupStatus::Armed
    } else {
        CleanupStatus::Idle
    }
}

/// The action button's label; the armed step must be readable.
pub fn cleanup_action_label(status: CleanupStatus) -> &'static str {
    match status {
        CleanupStatus::Idle => "Run cleanup…",
        CleanupStatus::Armed => "Confirm cleanup",
        CleanupStatus::Running => "Cleaning up…",
    }
}

/// Whether the action button is disabled (in flight, nothing else).
pub fn cleanup_disabled(state: &CleanupState, auto_running: bool) -> bool {
    // `auto_running` is the server's `running` flag from the last Answered
    // status; the caller passes `false` for any non-Answered state, so an
    // Unavailable or Failed status never disables the action.
    if auto_running {
        return true;
    }
    state.running
}

/// The fixed copy of the documented degraded-server state.
///
/// Deliberately **not** the server's own 501 text: the panel never renders a
/// body from a 501 (the classifier discards it before decoding — D-2), so a
/// proxy-supplied body cannot reach the screen and the UI copy cannot drift
/// with a server constant.
pub const CLEANUP_UNAVAILABLE_MESSAGE: &str = "Cleanup is not available in this build.";

/// The warning shown between arming and confirming.
pub const CLEANUP_ARMED_NOTICE: &str =
    "This deletes memories older than the retention window. Confirm to run it.";

/// The `data-testid` of the rendered report.
pub const CLEANUP_REPORT_TESTID: &str = "maintenance-report";

/// The `data-testid` of the business-refusal note.
pub const CLEANUP_REFUSED_TESTID: &str = "maintenance-refused";

/// The `data-testid` of the unavailable note.
pub const CLEANUP_UNAVAILABLE_TESTID: &str = "maintenance-unavailable";

/// The `data-testid` of the failure note.
pub const CLEANUP_ERROR_TESTID: &str = "maintenance-error";

/// The `data-testid` of the armed notice.
pub const CLEANUP_ARMED_TESTID: &str = "maintenance-armed";

/// The maintenance dialog's heading.
pub const MAINTENANCE_TITLE: &str = "Run cleanup?";

/// The id the dialog surface's `aria-labelledby` points at.
pub const MAINTENANCE_TITLE_ID: &str = "maintenance-dialog-title";

/// The class of the rendered report.
pub const CLEANUP_REPORT_CLASS: &str = "maintenance-report";

/// The class of the business-refusal note.
pub const CLEANUP_REFUSED_CLASS: &str = "maintenance-refused";

/// The class of the unavailable note.
pub const CLEANUP_UNAVAILABLE_CLASS: &str = "maintenance-unavailable";

/// The class of the failure note.
pub const CLEANUP_ERROR_CLASS: &str = "maintenance-error";

/// One rendered report row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupReportRow {
    pub testid: &'static str,
    pub label: &'static str,
    pub hint: Option<&'static str>,
    pub count: u64,
}

/// The five report rows, in issue 39's field order.
///
/// The counts are shown exactly as the server answered them: the UI does not
/// re-derive cross-field sums, so a backend grouping slip cannot be masked by
/// browser arithmetic (D-3).
pub fn cleanup_report_rows(report: &CleanupReport) -> [CleanupReportRow; 5] {
    [
        CleanupReportRow {
            testid: "maintenance-deleted",
            label: "Memories deleted",
            hint: None,
            count: report.deleted_count,
        },
        CleanupReportRow {
            testid: "maintenance-user",
            label: "User memories deleted",
            hint: None,
            count: report.user_count,
        },
        CleanupReportRow {
            testid: "maintenance-project",
            label: "Project memories deleted",
            hint: None,
            count: report.project_count,
        },
        CleanupReportRow {
            testid: "maintenance-prompts",
            label: "Prompts deleted",
            hint: None,
            count: report.prompts_deleted,
        },
        CleanupReportRow {
            testid: "maintenance-protected",
            label: "Memories spared",
            hint: Some("Spared because a linked prompt expired recently."),
            count: report.protected_memories_skipped,
        },
    ]
}

/// The outcome block's render shape.
///
/// The `Report` arm carries the five rows inline: they are `Copy` and built on
/// the render path, so boxing them would add an allocation per render for no
/// gain. The variant-size spread is the price of that.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcomeView {
    Nothing,
    Report([CleanupReportRow; 5]),
    Refused(String),
    Unavailable(&'static str),
    Failed(String),
}

/// Map the last outcome onto the render shape.
pub fn cleanup_outcome_view(outcome: Option<&CleanupOutcome>) -> CleanupOutcomeView {
    match outcome {
        None => CleanupOutcomeView::Nothing,
        Some(CleanupOutcome::Ran(report)) => {
            CleanupOutcomeView::Report(cleanup_report_rows(report))
        }
        Some(CleanupOutcome::Refused(message)) => CleanupOutcomeView::Refused(message.clone()),
        Some(CleanupOutcome::Unavailable) => {
            CleanupOutcomeView::Unavailable(CLEANUP_UNAVAILABLE_MESSAGE)
        }
        Some(CleanupOutcome::Failed(message)) => CleanupOutcomeView::Failed(message.clone()),
    }
}

/// Run one confirmed cleanup and classify its answer.
///
/// Reads the raw status and bytes because a `501` has to be recognised before
/// the body is decoded ([`cleanup_outcome`], D-2).
async fn run_cleanup(auth: &AuthContext) -> CleanupOutcome {
    match fetch_status_and_bytes(&cleanup_spec(), auth).await {
        Ok((status, bytes)) => cleanup_outcome(status, &bytes),
        Err(failure) => CleanupOutcome::Failed(failure.to_string()),
    }
}

/// The status row's answer, as the panel holds it. `Loading` until the first
/// fetch lands; the last answer stays on screen while a refetch is in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupAutoState {
    Loading,
    Ready(CleanupAutoOutcome),
}

/// One status read. Returns whatever the server answered, `Failed` included;
/// the caller stores that outcome as the new state, so a failed refetch
/// replaces the previous answer rather than keeping it.
async fn fetch_cleanup_status(auth: &AuthContext) -> CleanupAutoOutcome {
    match fetch_status_and_bytes(&cleanup_status_spec(), auth).await {
        Ok((status, bytes)) => cleanup_auto_outcome(status, &bytes),
        Err(failure) => CleanupAutoOutcome::Failed(failure.to_string()),
    }
}

/// The W6.7 Settings screen.
///
/// It reads `/api/health` and `/api/stats` on every mount, and adds the
/// Maintenance section, which calls `POST /api/cleanup` **only** after an
/// explicit arm-then-confirm click — never on mount, never on reload, never on
/// a timer. A `501` from that endpoint is rendered as the documented "not
/// available in this build" state (D-15), not as an error. `/api/deduplicate`
/// and `/api/migration/*` remain uncalled (Decision 3).
#[component]
pub fn SettingsPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let state = RwSignal::new(SettingsScreen::Loading);
    let auto_status = RwSignal::new(CleanupAutoState::Loading);

    // The status row's only network path (Decision 1): the mount effect, the
    // Reload button, and the continuation after a cleanup run. No timer, no
    // poll, no call from the reducer.
    let refresh_status = Callback::new({
        let auth = auth.clone();
        move |_: ()| {
            let auth = auth.clone();
            leptos::task::spawn_local(async move {
                let outcome = fetch_cleanup_status(&auth).await;
                auto_status.set(CleanupAutoState::Ready(outcome));
            });
        }
    });

    let reload = Callback::new({
        let auth = auth.clone();
        move |_: ()| {
            let auth = auth.clone();
            state.set(SettingsScreen::Loading);
            leptos::task::spawn_local(async move {
                let health_status = health(&auth).await;
                let stats = api_request::request::<StatsView>(&stats_spec(), &auth).await;
                match (health_status, stats) {
                    (Ok(health), Ok(stats)) => state.set(settings_view(&health, &stats)),
                    (Err(failure), _) | (_, Err(failure)) => {
                        state.set(SettingsScreen::Error(failure.to_string()))
                    }
                }
            });
        }
    });
    Effect::new(move |_| reload.run(()));
    Effect::new(move |_| refresh_status.run(()));

    // The Maintenance section's only path to the network: this callback is
    // reachable from the dialog's Confirm handler below and from nowhere else
    // (no reactive effect, no mount hook, no interval, no call from `reload`).
    let cleanup = RwSignal::new(CleanupState::default());
    let action_ref = NodeRef::<html::Span>::new();
    let dispatch = Callback::new({
        let auth = auth.clone();
        move |action: CleanupAction| {
            let step = cleanup_next(&cleanup.get_untracked(), CleanupEvent::Action(action));
            cleanup.set(step.state);
            if !step.run {
                return;
            }
            let auth = auth.clone();
            leptos::task::spawn_local(async move {
                let outcome = run_cleanup(&auth).await;
                cleanup.update(|current| {
                    *current = cleanup_next(current, CleanupEvent::Finished(outcome)).state;
                });
                // Site 3 of 3: a finished run changes what the status row reads.
                refresh_status.run(());
            });
        }
    });

    // Created once, outside the render closure: a tracker rebuilt on every
    // cleanup render would never see the armed -> idle transition it watches
    // for.
    track_section_focus_return(
        Signal::derive(move || {
            let current = cleanup.get();
            current.armed || current.running
        }),
        action_ref,
    );

    view! {
        <section class="settings-panel" data-testid="settings-panel">
            <h2>"Settings"</h2>
            <Button
                class="settings-reload"
                attr:data-testid="settings-reload"
                on_click=move |_| {
                    reload.run(());
                    refresh_status.run(());
                }
            >
                "Reload"
            </Button>
            {move || {
                match state.get() {
                    SettingsScreen::Loading => view! {
                        <StateBlock
                            kind=BlockKind::Loading
                            message="Loading status…"
                            class="state-loading"
                            testid="settings-loading"
                        />
                    }
                    .into_any(),
                    SettingsScreen::Loaded {
                        status,
                        auth_enabled,
                        total,
                        by_user,
                        by_project,
                        by_type,
                    } => {
                        let cloud: Vec<AnyView> = by_type
                            .iter()
                            .map(|(kind, count)| {
                                let label = format!("{kind} · {count}");
                                view! { <Tag>{label}</Tag> }.into_any()
                            })
                            .collect();
                        view! {
                            <dl class="settings-status" data-testid="settings-status">
                                <dt>"Health"</dt>
                                <dd data-testid="settings-health">
                                    {format!("{status} · authEnabled: {auth_enabled}")}
                                </dd>
                                <dt>"Memories"</dt>
                                <dd data-testid="settings-total">{format!("total {total}")}</dd>
                                <dt>"By scope"</dt>
                                <dd data-testid="settings-by-scope">
                                    {format!("user {by_user} · project {by_project}")}
                                </dd>
                                <dt>"By type"</dt>
                                <dd data-testid="settings-by-type">
                                    <div class="settings-by-type-cloud">
                                        {if by_type.is_empty() {
                                            view! {
                                                <span class="settings-by-type-none">"(none)"</span>
                                            }
                                                .into_any()
                                        } else {
                                            cloud.into_iter().collect_view().into_any()
                                        }}
                                    </div>
                                </dd>
                            </dl>
                        }
                            .into_any()
                    }
                    SettingsScreen::Error(message) => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=message
                            class="state-error"
                            testid="settings-error"
                        />
                    }
                    .into_any(),
                }
            }}
            {move || {
                // Bound first: `cleanup_outcome_view(snapshot.last.as_ref())`
                // needs an owner for the borrow (a temporary is E0716).
                let snapshot = cleanup.get();
                let status = cleanup_status(&snapshot);
                let outcome = cleanup_outcome_view(snapshot.last.as_ref());
                let armed_notice = (status == CleanupStatus::Armed).then(|| {
                    // thaw 0.4.8's MessageBar spreads no attrs (its root takes
                    // only `class` and `role`), so `attr:data-testid` has
                    // nowhere to land — the F4 wrapper-div fallback carries
                    // the testid, with no class (no census impact).
                    view! {
                        <div data-testid=CLEANUP_ARMED_TESTID>
                            <MessageBar intent=MessageBarIntent::Warning>
                                <MessageBarBody>{CLEANUP_ARMED_NOTICE}</MessageBarBody>
                            </MessageBar>
                        </div>
                    }
                });
                // The final decision is the dialog's, never an inline second
                // click: `open` is derived from the reducer and the setter maps
                // a close request (Esc, mask) onto `CleanupAction::Cancel`.
                let open = Signal::derive(move || cleanup.get().armed);
                let set_open = SignalSetter::map(move |value: bool| {
                    if !value {
                        dispatch.run(CleanupAction::Cancel);
                    }
                });
                let surface = NodeRef::<html::Div>::new();
                let confirm_dialog = (status == CleanupStatus::Armed)
                    .then(|| {
                        view! {
                            <Dialog open=(open, set_open) mask_closeable=false>
                                <DialogSurface attr:aria-labelledby=MAINTENANCE_TITLE_ID>
                                    <DialogBody>
                                        <div
                                            class="confirm-dialog"
                                            data-testid="maintenance-dialog"
                                            node_ref=surface
                                            on:keydown=move |event: leptos::ev::KeyboardEvent| {
                                                if let Some(element) = surface.get_untracked() {
                                                    trap_tab(&event, &element);
                                                }
                                            }
                                        >
                                            <DialogTitle
                                                attr:id=MAINTENANCE_TITLE_ID
                                                attr:data-testid="maintenance-dialog-title"
                                            >
                                                {MAINTENANCE_TITLE}
                                            </DialogTitle>
                                            <p class="maintenance-dialog-copy">{CLEANUP_ARMED_NOTICE}</p>
                                            <DialogActions attr:data-testid="maintenance-dialog-actions">
                                                <Button
                                                    appearance=ButtonAppearance::Primary
                                                    attr:data-testid="maintenance-dialog-confirm"
                                                    on_click=move |_| dispatch.run(CleanupAction::Confirm)
                                                >
                                                    "Confirm cleanup"
                                                </Button>
                                                <Button
                                                    appearance=ButtonAppearance::Secondary
                                                    attr:data-testid="maintenance-dialog-cancel"
                                                    on_click=move |_| dispatch.run(CleanupAction::Cancel)
                                                >
                                                    "Cancel"
                                                </Button>
                                            </DialogActions>
                                        </div>
                                    </DialogBody>
                                </DialogSurface>
                            </Dialog>
                        }
                    });
                let auto_view = match auto_status.get() {
                    CleanupAutoState::Loading => ().into_any(),
                    CleanupAutoState::Ready(CleanupAutoOutcome::Answered(answer)) => {
                        let label = cleanup_last_run_label(answer.last_run_ms);
                        view! {
                            <dl class="maintenance-auto" data-testid="maintenance-auto">
                                <dt>"Automatic cleanup"</dt>
                                <dd data-testid="maintenance-auto-enabled">
                                    {if answer.enabled { "on" } else { "off" }}
                                </dd>
                                <dt>"Interval"</dt>
                                <dd data-testid="maintenance-auto-interval">
                                    {format!("{} s", answer.interval_seconds)}
                                </dd>
                                <dt>"Last run"</dt>
                                <dd data-testid="maintenance-auto-last">{label}</dd>
                                <dt>"Running"</dt>
                                <dd data-testid="maintenance-auto-running">
                                    {if answer.running { "yes" } else { "no" }}
                                </dd>
                            </dl>
                        }
                        .into_any()
                    }
                    CleanupAutoState::Ready(CleanupAutoOutcome::Unavailable) => {
                        view! {
                            <p class="maintenance-unavailable" data-testid="maintenance-auto-unavailable">
                                "Automatic cleanup status is not available in this build."
                            </p>
                        }
                        .into_any()
                    }
                    CleanupAutoState::Ready(CleanupAutoOutcome::Failed(message)) => {
                        view! {
                            <p class="maintenance-error" data-testid="maintenance-auto-failed">{message}</p>
                        }
                        .into_any()
                    }
                };
                let outcome_view = match outcome {
                    CleanupOutcomeView::Nothing => ().into_any(),
                    CleanupOutcomeView::Report(rows) => {
                        view! {
                            <h4>"Last cleanup"</h4>
                            <dl class=CLEANUP_REPORT_CLASS data-testid=CLEANUP_REPORT_TESTID>
                                {rows
                                    .into_iter()
                                    .map(|row| {
                                        let hint = row
                                            .hint
                                            .map(|hint| {
                                                view! { <span class="maintenance-hint">{hint}</span> }
                                            });
                                        view! {
                                            <dt>{row.label}</dt>
                                            <dd data-testid=row.testid>
                                                <span class="maintenance-count">{row.count}</span>
                                                {hint}
                                            </dd>
                                        }
                                    })
                                    .collect_view()}
                            </dl>
                        }
                            .into_any()
                    }
                    CleanupOutcomeView::Refused(message) => {
                        view! {
                            <p class=CLEANUP_REFUSED_CLASS data-testid=CLEANUP_REFUSED_TESTID>
                                {message}
                            </p>
                        }
                            .into_any()
                    }
                    CleanupOutcomeView::Unavailable(message) => {
                        view! {
                            <p class=CLEANUP_UNAVAILABLE_CLASS data-testid=CLEANUP_UNAVAILABLE_TESTID>
                                {message}
                            </p>
                        }
                            .into_any()
                    }
                    CleanupOutcomeView::Failed(message) => {
                        view! {
                            <p class=CLEANUP_ERROR_CLASS data-testid=CLEANUP_ERROR_TESTID>{message}</p>
                        }
                            .into_any()
                    }
                };
                view! {
                    <section
                        class="maintenance"
                        data-testid="maintenance-section"
                        aria-label="Maintenance"
                    >
                        <h3>"Maintenance"</h3>
                        <p>
                            "Cleanup deletes memories older than the retention window. It is never run automatically."
                        </p>
                        {auto_view}
                        {armed_notice}
                        <span node_ref=action_ref>
                            <Button
                                appearance=ButtonAppearance::Primary
                                class="maintenance-action"
                                attr:data-testid="maintenance-action"
                                disabled=Signal::derive(move || {
                                    // Only an Answered `running: true` disables on
                                    // the server's word; Unavailable, Failed and
                                    // Loading pass `false` and never disable.
                                    let server_running = matches!(
                                        auto_status.get(),
                                        CleanupAutoState::Ready(CleanupAutoOutcome::Answered(
                                            CleanupAutoStatus { running: true, .. }
                                        ))
                                    );
                                    cleanup_disabled(&cleanup.get(), server_running)
                                        || cleanup.get().armed
                                })
                                loading=Signal::derive(move || cleanup.get().running)
                                on_click=move |_| dispatch.run(CleanupAction::Arm)
                            >
                                {cleanup_action_label(status)}
                            </Button>
                        </span>
                        {confirm_dialog}
                        {outcome_view}
                    </section>
                }
            }}
        </section>
    }
}

//! The Memory Explorer Graph screen (Step 9).
//!
//! A read-only hub: one selected project scope, a User centre and five spokes
//! (Workflow, Projects, Project Facts, Decisions, Memory/Other). The non-memory
//! spokes reuse the profile and project rosters; the three memory spokes read
//! `GET /api/graph?tag=<project tag>` once per real selection change. Every
//! graph response passes the generation fence before it touches the screen.

use leptos::prelude::*;
use serde::Deserialize;

use crate::agents::{ProjectRow, list_projects_spec};
use crate::api::auth::{AuthContext, read_marker_token};
use crate::api_request::{self, RequestSpec};
use crate::core_screens::{
    ProfileItem, ProfileView, TagInfo, TagsPage, get_user_profile_spec, list_tags_spec,
};
use crate::paths::{self, EndpointId};
use crate::state_block::{BlockKind, StateBlock};

/// The spokes show at most this many rows or leaves.
const SPOKE_LIMIT: usize = 10;

/// The graph request's fixed failure copy (never the server text, never the tag).
const GRAPH_ERROR_COPY: &str = "The graph could not be loaded. Choose the project again to retry.";

/// One leaf of a memory bucket, as `GET /api/graph` sends it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphLeaf {
    pub id: String,
    pub shard_index: u32,
    pub created_at: i64,
    pub label: String,
}

/// One memory bucket: the exact total and at most ten leaves.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphBucket {
    pub total: u64,
    pub leaves: Vec<GraphLeaf>,
}

/// The `GET /api/graph` payload: all three buckets are always present.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphDto {
    pub facts: GraphBucket,
    pub decisions: GraphBucket,
    pub other: GraphBucket,
}

/// Whether a container tag is a valid project scope: at least three
/// `_`-separated segments, the penultimate exactly `project`, the last exactly
/// 16 lowercase hex characters. Re-implements `split_container_tag` plus
/// `is_valid_scope_hash` (`crates/mem-core/src/scope.rs:119-124,150-180`).
pub fn is_valid_project_tag(tag: &str) -> bool {
    let segments: Vec<&str> = tag.split('_').collect();
    if segments.len() < 3 {
        return false;
    }
    let scope = segments[segments.len() - 2];
    let hash = segments[segments.len() - 1];
    scope == "project"
        && hash.len() == 16
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The initial project tag: the first valid entry of the served `project[]`.
/// That order is the store's DISTINCT order, not a ranking, and it may change
/// when data changes. No project context is consulted.
pub fn initial_project_tag(project: &[TagInfo]) -> Option<&str> {
    project
        .iter()
        .map(|entry| entry.tag.as_str())
        .find(|tag| is_valid_project_tag(tag))
}

/// The Workflow spoke: the first ten descriptions, no invented count.
pub fn workflow_spoke(workflows: &[ProfileItem]) -> Vec<String> {
    workflows
        .iter()
        .take(SPOKE_LIMIT)
        .map(|item| item.description.clone())
        .collect()
}

/// The Projects spoke: the first ten project ids, and whether an eleventh row
/// arrived (the "More available" marker).
pub fn projects_spoke(rows: &[ProjectRow]) -> (Vec<String>, bool) {
    let shown = rows
        .iter()
        .take(SPOKE_LIMIT)
        .map(|row| row.project_id.clone())
        .collect();
    (shown, rows.len() > SPOKE_LIMIT)
}

/// The `+N` of a memory bucket: `total - shown`, only when the total exceeds
/// what is shown.
pub fn more_count(total: u64, shown: usize) -> Option<u64> {
    let shown = shown as u64;
    (total > shown).then(|| total - shown)
}

/// The generation fence. Every graph request takes the next generation; a
/// response applies only when its generation is still the current one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Fence {
    current: u64,
}

impl Fence {
    /// Starts a request: returns its generation and makes it current.
    pub fn begin(&mut self) -> u64 {
        self.current += 1;
        self.current
    }

    /// Whether a response of `generation` may still apply.
    pub fn apply(&self, generation: u64) -> bool {
        generation == self.current
    }
}

/// The one graph request a selection change issues: none when nothing is
/// selected or the tag did not change.
pub fn graph_request(current: Option<&str>, next: Option<&str>) -> Option<RequestSpec> {
    let next = next?;
    if current == Some(next) {
        return None;
    }
    Some(RequestSpec::get(paths::endpoint(EndpointId::GetGraph).template).with_query("tag", next))
}

/// Fetches one graph bucket set and applies it only if its generation is
/// still current. A stale response, success or error, changes nothing.
fn start_graph(
    auth: AuthContext,
    spec: RequestSpec,
    fence: RwSignal<Fence>,
    graph: RwSignal<Option<GraphDto>>,
    graph_error: RwSignal<bool>,
) {
    let mut generation = 0;
    fence.update(|state| generation = state.begin());
    graph.set(None);
    graph_error.set(false);
    leptos::task::spawn_local(async move {
        let outcome = api_request::request::<GraphDto>(&spec, &auth).await;
        if !fence.with_untracked(|state| state.apply(generation)) {
            return;
        }
        match outcome {
            Ok(dto) => graph.set(Some(dto)),
            Err(_) => graph_error.set(true),
        }
    });
}

/// The picker shows at most this many project scopes.
pub const PICKER_LIMIT: usize = 200;

/// The bounded-list note, present only when the valid list exceeds the cap.
pub fn picker_bound_note(valid_count: usize) -> Option<String> {
    (valid_count > PICKER_LIMIT).then(|| {
        format!("Showing a bounded list: the first {PICKER_LIMIT} of {valid_count} project scopes.")
    })
}

/// The graph screen's root panel.
#[component]
pub fn GraphPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let tags_loaded = RwSignal::new(false);
    let project_tags = RwSignal::new(Vec::<TagInfo>::new());
    let projects = RwSignal::new(Vec::<ProjectRow>::new());
    let workflows = RwSignal::new(Vec::<ProfileItem>::new());
    let selected = RwSignal::new(None::<String>);
    let graph = RwSignal::new(None::<GraphDto>);
    let graph_error = RwSignal::new(false);
    let fence = RwSignal::new(Fence::default());

    leptos::task::spawn_local({
        let auth = auth.clone();
        async move {
            let tags = api_request::request::<TagsPage>(&list_tags_spec(), &auth)
                .await
                .map(|page| page.project)
                .unwrap_or_default();
            let roster = api_request::request::<Vec<ProjectRow>>(
                &list_projects_spec().with_query("limit", "11"),
                &auth,
            )
            .await
            .unwrap_or_default();
            let profile = api_request::request::<ProfileView>(&get_user_profile_spec(), &auth)
                .await
                .ok();
            let initial = initial_project_tag(&tags).map(str::to_string);
            project_tags.set(tags);
            projects.set(roster);
            workflows.set(
                profile
                    .and_then(|view| view.profile_data)
                    .map(|data| data.workflows)
                    .unwrap_or_default(),
            );
            tags_loaded.set(true);
            if let Some(tag) = initial {
                selected.set(Some(tag.clone()));
                if let Some(spec) = graph_request(None, Some(&tag)) {
                    start_graph(auth.clone(), spec, fence, graph, graph_error);
                }
            }
        }
    });

    let on_change = {
        let auth = auth.clone();
        move |event: leptos::ev::Event| {
            let value = event_target_value(&event);
            let previous = selected.get_untracked();
            selected.set(Some(value.clone()));
            if let Some(spec) = graph_request(previous.as_deref(), Some(&value)) {
                start_graph(auth.clone(), spec, fence, graph, graph_error);
            }
        }
    };

    let picker = move || {
        let options = project_tags.get();
        let valid: Vec<TagInfo> = options
            .into_iter()
            .filter(|entry| is_valid_project_tag(&entry.tag))
            .collect();
        let note = picker_bound_note(valid.len());
        let valid: Vec<TagInfo> = valid.into_iter().take(PICKER_LIMIT).collect();
        if valid.is_empty() {
            return view! {
                <StateBlock
                    kind=Signal::derive(|| BlockKind::Empty)
                    message="No project memory scope is available yet."
                    testid="graph-empty"
                />
            }
            .into_any();
        }
        view! {
            <label class="graph-picker">
                <span>"Project"</span>
                <select
                    data-testid="graph-tag-select"
                    prop:value=move || selected.get().unwrap_or_default()
                    on:change=on_change.clone()
                >
                    {valid
                        .into_iter()
                        .map(|entry| {
                            let label = entry
                                .project_name
                                .clone()
                                .unwrap_or_else(|| entry.tag.clone());
                            view! { <option value=entry.tag.clone()>{label}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
            {note.map(|text| view! { <p class="graph-more">{text}</p> })}
        }
        .into_any()
    };

    let spokes = move || {
        let graph_now = graph.get();
        let facts = graph_now.as_ref().map(|dto| dto.facts.clone());
        let decisions = graph_now.as_ref().map(|dto| dto.decisions.clone());
        let other = graph_now.as_ref().map(|dto| dto.other.clone());
        let (project_ids, more) = projects_spoke(&projects.get());
        let workflow_lines = workflow_spoke(&workflows.get());
        let memory_spoke = |title: &'static str,
                            testid: &'static str,
                            bucket: Option<GraphBucket>| {
            view! {
                <section class="graph-spoke" data-testid=testid>
                    <h3>{title}</h3>
                    {match bucket {
                        None => view! { <p class="graph-loading">"Loading"</p> }.into_any(),
                        Some(bucket) => {
                            let shown = bucket.leaves.len();
                            let more = more_count(bucket.total, shown);
                            view! {
                                <p>{format!("{} total", bucket.total)}</p>
                                <ul>
                                    {bucket
                                        .leaves
                                        .into_iter()
                                        .map(|leaf| view! { <li>{leaf.label}</li> })
                                        .collect_view()}
                                </ul>
                                {more.map(|count| view! { <p class="graph-more">{format!("+{count}")}</p> })}
                            }
                            .into_any()
                        }
                    }}
                </section>
            }
        };
        view! {
            <div class="graph-hub">
                <svg class="graph-connectors" aria-hidden="true" viewBox="0 0 100 100" preserveAspectRatio="none">
                    <line x1="50" y1="50" x2="50" y2="8" />
                    <line x1="50" y1="50" x2="92" y2="32" />
                    <line x1="50" y1="50" x2="80" y2="90" />
                    <line x1="50" y1="50" x2="20" y2="90" />
                    <line x1="50" y1="50" x2="8" y2="32" />
                </svg>
                <section class="graph-centre" data-testid="graph-centre">
                    <h2>"User"</h2>
                </section>
                <section class="graph-spoke" data-testid="graph-workflows">
                    <h3>"Workflow"</h3>
                    <ul>
                        {workflow_lines.into_iter().map(|line| view! { <li>{line}</li> }).collect_view()}
                    </ul>
                </section>
                <section class="graph-spoke" data-testid="graph-projects">
                    <h3>"Projects"</h3>
                    <ul>
                        {project_ids.into_iter().map(|id| view! { <li>{id}</li> }).collect_view()}
                    </ul>
                    {more.then(|| view! { <p class="graph-more">"More available"</p> })}
                </section>
                {memory_spoke("Project Facts", "graph-facts", facts)}
                {memory_spoke("Decisions", "graph-decisions", decisions)}
                {memory_spoke("Memory", "graph-other", other)}
            </div>
        }
    };

    view! {
        <section class="graph-panel" data-testid="graph-panel">
            <h2>"Graph"</h2>
            {move || {
                if !tags_loaded.get() {
                    view! { <p class="graph-loading">"Loading"</p> }.into_any()
                } else {
                    picker()
                }
            }}
            {move || graph_error.get().then(|| view! {
                <p class="state-error" data-testid="graph-error">{GRAPH_ERROR_COPY}</p>
            })}
            {spokes}
        </section>
    }
}

//! The markdown folder status screen (issue 184, phase 2).
//!
//! Three layers:
//!
//! - **DTOs** mirroring `mem_web::api::dto`'s markdown shapes (camelCase,
//!   unknown keys ignored).
//! - **Request specs** for the two pinned routes: the folder snapshot and one
//!   reconcile pass (report-only without a token).
//! - **Classifiers and pure view helpers**: the outcome arms, the token rule and
//!   the rendered lines, all unit-tested.
//!
//! The wire carries no error code for the two `409`s (both share one status and
//! a free-form `error`), so the fixed strings are transcribed as constants here
//! and compared byte-exactly; a reindex that answers `200 success:false` is a
//! business answer, classified **before** any status arm (the envelope turns it
//! into `ApiError::Server { status: 200 }`).
//!
//! The tag comes from `GET /api/tags` — those rows are container tags, exactly
//! what `?tag=` takes. The panel passes no modifier to `StateBlock`: the block's
//! own testid and message are the discriminator (the base block styling still
//! applies), and that keeps this module at zero new stylesheet sites.

use leptos::prelude::*;
use serde::Deserialize;
use thaw::{
    Button, Card, CardHeader, CardHeaderDescription, Table, TableBody, TableCell, TableHeader,
    TableHeaderCell, TableRow,
};

use crate::api::auth::{AuthContext, read_marker_token};
use crate::api::envelope::ApiError;
use crate::api_request::{self, RequestSpec};
use crate::core_screens::{TagInfo, TagsPage, list_tags_spec};
use crate::paths::{self, EndpointId};
use crate::screens::format_created_at;
use crate::state_block::{BlockKind, StateBlock};

/// The markdown mismatch's `409` body, transcribed from
/// `crates/mem-web/src/api/ports.rs:519-520`.
pub const CONFIRMATION_MISMATCH: &str = "confirmation does not match the current missing set";

/// The markdown single-flight refusal's `409` body, transcribed from
/// `crates/mem-web/src/api/ports.rs:522-523`.
pub const MARKDOWN_BUSY: &str = "a markdown reconcile is already running";

/// The reindex-while-disabled `200` business body, transcribed from
/// `crates/mem-web/src/api/ports.rs:525-526`.
pub const MARKDOWN_NOT_ENABLED: &str = "markdown backend is not enabled";

/// The disabled-backend refusal: a diagnosis, the exact remedy, and the fact
/// that the folder is plaintext (ADR-0039: the folder is never inside the
/// encrypted verbatim tier).
pub const MARKDOWN_DISABLED_COPY: &str = "The markdown backend is off: memoryBackend is not set to \"markdown\", so no folder is indexed. Set memoryBackend and markdownPath in your config, then restart. The folder is plain text on disk; it is not the encrypted Verbatim tier.";

/// The empty-project-roster arm. The panel's `NoTags` renders this as an Info
/// block; the text is what tells it apart (no modifier is emitted).
pub const MARKDOWN_NO_TAGS_COPY: &str = "No project tags yet: this screen is scoped by a container tag, so there is nothing to check. Create a project first.";

/// The documented unwired-port (501) copy.
pub const MARKDOWN_UNAVAILABLE_COPY: &str = "The markdown backend is not wired in this build.";

/// A `/api/tags` failure: the roster could not be read, so no folder check was
/// possible. Its own sentence — a 501 on the roster route is not the markdown
/// backend's "not wired" refusal, and the user must not be told the wrong
/// endpoint failed.
pub const MARKDOWN_TAGS_FAILED_COPY: &str =
    "The tag roster could not be read, so no folder check was possible.";

/// The stale-token refusal copy.
pub const MARKDOWN_STALE_TOKEN_COPY: &str = "The folder changed since that check, so nothing was deleted. Run Check folder again to see the current missing set.";

/// The single-flight refusal copy.
pub const MARKDOWN_BUSY_COPY: &str = "Another reconcile is already running, so nothing was deleted. Try Check folder again once it finishes.";

/// `GET /api/markdown/status` data payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownStatusDto {
    pub enabled: bool,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub file_count: usize,
    #[serde(default)]
    pub indexed_count: usize,
    #[serde(default)]
    pub missing_count: usize,
    #[serde(default)]
    pub last_reconcile_at: Option<i64>,
    #[serde(default)]
    pub watcher_active: bool,
}

/// `POST /api/markdown/reindex` data payload — one reconcile pass.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownReconcileDto {
    #[serde(default)]
    pub scanned: usize,
    #[serde(default)]
    pub upserted: usize,
    #[serde(default)]
    pub unchanged: usize,
    #[serde(default)]
    pub deleted: usize,
    #[serde(default)]
    pub missing_on_disk: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub confirmation: Option<String>,
    #[serde(default)]
    pub finished_at: i64,
}

/// The counts the panel renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counts {
    pub path: Option<String>,
    pub file_count: usize,
    pub indexed_count: usize,
    pub missing_count: usize,
    pub last_reconcile_at: Option<i64>,
}

/// One reconcile report, projected for the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportView {
    pub scanned: usize,
    pub upserted: usize,
    pub unchanged: usize,
    pub deleted: usize,
    pub missing: Vec<String>,
    pub errors: Vec<String>,
    pub token: Option<String>,
    pub finished_at: i64,
}

/// The reindex failure arms. `NotEnabled` is a `200` business answer, never a
/// server error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReindexArm {
    NotEnabled,
    StaleToken,
    Busy,
    Unavailable,
    Failed(String),
}

/// The screen's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenView {
    /// Before the first answer (mount only).
    Loading,
    /// The project roster is empty: no tag to scope a check by.
    NoTags,
    /// `enabled: false` — the configured backend is not markdown.
    Disabled,
    /// The documented `501` unwired-port degrade.
    Unavailable,
    /// A real failure, carrying the bounded Display.
    Failed(String),
    /// A loaded snapshot, plus the last report and any reindex failure.
    Ready {
        counts: Counts,
        report: Option<ReportView>,
        failure: Option<ReindexArm>,
    },
}

/// The spec for one tag's folder snapshot. `tag` is the only query pair.
pub fn markdown_status_spec(tag: &str) -> RequestSpec {
    RequestSpec::get(paths::endpoint(EndpointId::MarkdownStatus).template).with_query("tag", tag)
}

/// The spec for one reconcile pass. No `confirm` is the report-only pass (the
/// server deletes nothing on that path by construction); a `confirm` travels in
/// the JSON body, never the query.
pub fn markdown_reindex_spec(tag: &str, confirm: Option<&str>) -> RequestSpec {
    let spec = RequestSpec::post(paths::endpoint(EndpointId::MarkdownReindex).template)
        .with_query("tag", tag);
    match confirm {
        Some(token) => spec.with_body(serde_json::json!({ "confirm": token })),
        None => spec,
    }
}

/// The tag the panel is scoped by: the first project tag, else `None`.
///
/// Never the user roster: `?tag=` takes a container tag, and an empty project
/// roster is its own `NoTags` arm rather than a fetch the guard would refuse.
pub fn select_tag(page: &TagsPage) -> Option<String> {
    page.project.first().map(|info| info.tag.clone())
}

/// Classify a status answer.
pub fn status_view(result: Result<MarkdownStatusDto, ApiError>) -> ScreenView {
    match result {
        Ok(dto) if !dto.enabled => ScreenView::Disabled,
        Ok(dto) => ScreenView::Ready {
            counts: Counts {
                path: dto.path,
                file_count: dto.file_count,
                indexed_count: dto.indexed_count,
                missing_count: dto.missing_count,
                last_reconcile_at: dto.last_reconcile_at,
            },
            report: None,
            failure: None,
        },
        Err(ApiError::Server { status: 501, .. }) => ScreenView::Unavailable,
        Err(error) => ScreenView::Failed(error.to_string()),
    }
}

/// Apply a status answer without discarding the newest user action.
///
/// A post-delete re-read only exists to refresh the counts (the reindex DTO
/// carries none); the slot's `report` and `failure` are the artifacts of a
/// check the user ran, and a `Check folder` answered inside that window must
/// not be overwritten by the older read. So a `Ready` answer onto a `Ready`
/// slot takes the answer's counts and keeps the slot's report and failure.
/// Any other answer — `Disabled`, `Unavailable`, `Failed`, a 501 — replaces
/// the slot wholesale: preserving a stale report under a dead status endpoint
/// would hide the failure and carry its token.
///
/// The report is taken from the **live** slot, which the confirm flow cleared
/// before the re-read started, so this can keep a report but never mint one.
pub fn apply_status_counts(
    current: ScreenView,
    answer: Result<MarkdownStatusDto, ApiError>,
) -> ScreenView {
    match (current, status_view(answer)) {
        (
            ScreenView::Ready {
                report, failure, ..
            },
            ScreenView::Ready { counts, .. },
        ) => ScreenView::Ready {
            counts,
            report,
            failure,
        },
        (_, next) => next,
    }
}

/// Project one reconcile DTO for the view.
pub fn report_view(dto: MarkdownReconcileDto) -> ReportView {
    ReportView {
        scanned: dto.scanned,
        upserted: dto.upserted,
        unchanged: dto.unchanged,
        deleted: dto.deleted,
        missing: dto.missing_on_disk,
        errors: dto.errors,
        token: dto.confirmation,
        finished_at: dto.finished_at,
    }
}

/// Classify a reindex failure.
///
/// The message comparison comes first: a disabled backend answers
/// `200 success:false`, which the envelope surfaces as a `200` server error,
/// and the two `409`s differ only by their fixed message.
pub fn reindex_arm(error: &ApiError) -> ReindexArm {
    if let ApiError::Server { status, message } = error {
        if message == MARKDOWN_NOT_ENABLED {
            return ReindexArm::NotEnabled;
        }
        if *status == 409 && message == CONFIRMATION_MISMATCH {
            return ReindexArm::StaleToken;
        }
        if *status == 409 && message == MARKDOWN_BUSY {
            return ReindexArm::Busy;
        }
        if *status == 501 {
            return ReindexArm::Unavailable;
        }
    }
    ReindexArm::Failed(error.to_string())
}

/// Drop the report (and with it the token) on any reindex failure. The only way
/// back to a confirm is a fresh report.
pub fn apply_reindex_failure(view: ScreenView, arm: ReindexArm) -> ScreenView {
    match view {
        ScreenView::Ready { counts, .. } => ScreenView::Ready {
            counts,
            report: None,
            failure: Some(arm),
        },
        other => other,
    }
}

/// The confirmable delete: the token **and** a non-empty missing set, with the
/// count its label names.
pub fn confirm_token(view: &ScreenView) -> Option<(usize, String)> {
    let ScreenView::Ready {
        report: Some(report),
        ..
    } = view
    else {
        return None;
    };
    if report.missing.is_empty() {
        return None;
    }
    report
        .token
        .as_ref()
        .map(|token| (report.missing.len(), token.clone()))
}

/// The counts line. Never phrased as "in sync": a missing count of 0 is not
/// proof the walk finished.
pub fn counts_line(counts: &Counts) -> String {
    format!(
        "{} notes on disk · {} indexed rows · {} missing",
        counts.file_count, counts.indexed_count, counts.missing_count
    )
}

/// The last-reconcile line. The stamp is in-memory and resets per process, so
/// `None` says so instead of rendering an epoch date.
pub fn reconcile_line(at: Option<i64>) -> String {
    match at {
        Some(millis) => format!("Last reconcile: {}", format_created_at(millis)),
        None => "Last reconcile: never (this process)".to_string(),
    }
}

/// The first `cap` missing paths and how many were withheld.
pub fn missing_preview(paths: &[String], cap: usize) -> (Vec<String>, usize) {
    let shown: Vec<String> = paths.iter().take(cap).cloned().collect();
    let remaining = paths.len().saturating_sub(shown.len());
    (shown, remaining)
}

/// Whether an answer for `answer_tag` still belongs to `current_tag` — the
/// stale-response guard on a slow fetch.
pub fn applies_to(current_tag: &str, answer_tag: &str) -> bool {
    !answer_tag.is_empty() && current_tag == answer_tag
}

/// The copy for a `/api/tags` failure, bounded by the same `ApiError` Display
/// the other arms use.
pub fn tags_failure_copy(error: &ApiError) -> String {
    format!("{MARKDOWN_TAGS_FAILED_COPY} ({error})")
}

/// The copy for a reindex failure arm.
pub fn reindex_copy(arm: &ReindexArm) -> String {
    match arm {
        ReindexArm::NotEnabled => MARKDOWN_DISABLED_COPY.to_string(),
        ReindexArm::StaleToken => MARKDOWN_STALE_TOKEN_COPY.to_string(),
        ReindexArm::Busy => MARKDOWN_BUSY_COPY.to_string(),
        ReindexArm::Unavailable => MARKDOWN_UNAVAILABLE_COPY.to_string(),
        ReindexArm::Failed(message) => message.clone(),
    }
}

/// The markdown folder panel.
///
/// Mount reads `GET /api/tags` once and resolves the tag **before** any status
/// request; `Check folder` is the only reconcile trigger (no polling, so the
/// confirm token cannot be invalidated between the report the user read and the
/// click). Every outcome renders a `StateBlock` with its own testid; the blocks
/// carry no modifier, so the copy is the discriminator.
#[component]
pub fn MarkdownPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let tags = RwSignal::new(None::<Vec<TagInfo>>);
    let tag = RwSignal::new(None::<String>);
    let view = RwSignal::new(ScreenView::Loading);
    let in_flight = RwSignal::new(false);
    let deleted = RwSignal::new(None::<usize>);

    // One status read for a tag the caller already selected. The answer is
    // applied only while that tag is still current.
    let load_status = Callback::new({
        let auth = auth.clone();
        move |requested: String| {
            let auth = auth.clone();
            view.set(ScreenView::Loading);
            deleted.set(None);
            leptos::task::spawn_local(async move {
                let answer = api_request::request::<MarkdownStatusDto>(
                    &markdown_status_spec(&requested),
                    &auth,
                )
                .await;
                let current = tag.get_untracked();
                if !current
                    .as_deref()
                    .map(|current| applies_to(current, &requested))
                    .unwrap_or(false)
                {
                    return;
                }
                view.set(status_view(answer));
            });
        }
    });

    // Report-only pass. A bodyless POST cannot delete: the server's
    // `delete_allowed` is false by construction.
    let check = Callback::new({
        let auth = auth.clone();
        move |requested: String| {
            let auth = auth.clone();
            deleted.set(None);
            leptos::task::spawn_local(async move {
                let answer = api_request::request::<MarkdownReconcileDto>(
                    &markdown_reindex_spec(&requested, None),
                    &auth,
                )
                .await;
                let current = tag.get_untracked();
                if !current
                    .as_deref()
                    .map(|current| applies_to(current, &requested))
                    .unwrap_or(false)
                {
                    return;
                }
                match answer {
                    Ok(dto) => {
                        let report = report_view(dto);
                        view.update(|slot| {
                            let counts = match slot {
                                ScreenView::Ready { counts, .. } => Some(counts.clone()),
                                _ => None,
                            };
                            if let Some(counts) = counts {
                                *slot = ScreenView::Ready {
                                    counts,
                                    report: Some(report),
                                    failure: None,
                                };
                            }
                        });
                    }
                    Err(error) => {
                        let arm = reindex_arm(&error);
                        view.update(|slot| {
                            *slot = apply_reindex_failure(slot.clone(), arm.clone());
                        });
                    }
                }
            });
        }
    });

    // Confirmed pass. A double click must not send two requests, so the flag
    // is raised synchronously before the first await.
    let confirm = Callback::new({
        let auth = auth.clone();
        move |(requested, token): (String, String)| {
            if in_flight.get_untracked() {
                return;
            }
            in_flight.set(true);
            let auth = auth.clone();
            leptos::task::spawn_local(async move {
                let answer = api_request::request::<MarkdownReconcileDto>(
                    &markdown_reindex_spec(&requested, Some(&token)),
                    &auth,
                )
                .await;
                let current = tag.get_untracked();
                if !current
                    .as_deref()
                    .map(|current| applies_to(current, &requested))
                    .unwrap_or(false)
                {
                    in_flight.set(false);
                    return;
                }
                match answer {
                    Ok(dto) => {
                        deleted.set(Some(dto.deleted));
                        // D5.4's order, clear-then-reread: the report (and with
                        // it the token) goes before the status re-read starts, so
                        // no confirm is reachable while it runs. `in_flight` stays
                        // raised for the same window.
                        view.update(|slot| {
                            if let ScreenView::Ready { counts, .. } = slot {
                                *slot = ScreenView::Ready {
                                    counts: counts.clone(),
                                    report: None,
                                    failure: None,
                                };
                            }
                        });
                        // The counts are re-read rather than derived: the
                        // reindex DTO carries none.
                        let answer = api_request::request::<MarkdownStatusDto>(
                            &markdown_status_spec(&requested),
                            &auth,
                        )
                        .await;
                        let current = tag.get_untracked();
                        if current
                            .as_deref()
                            .map(|current| applies_to(current, &requested))
                            .unwrap_or(false)
                        {
                            // Counts-only merge: a `Check folder` answered
                            // inside this window keeps its report and failure.
                            view.update(|slot| {
                                *slot = apply_status_counts(slot.clone(), answer);
                            });
                        }
                        in_flight.set(false);
                    }
                    Err(error) => {
                        let arm = reindex_arm(&error);
                        view.update(|slot| {
                            *slot = apply_reindex_failure(slot.clone(), arm.clone());
                        });
                        in_flight.set(false);
                    }
                }
            });
        }
    });

    Effect::new(move |_| {
        let auth = auth.clone();
        leptos::task::spawn_local(async move {
            let page = match api_request::request::<TagsPage>(&list_tags_spec(), &auth).await {
                Ok(page) => page,
                Err(error) => {
                    view.set(ScreenView::Failed(tags_failure_copy(&error)));
                    return;
                }
            };
            let selected = select_tag(&page);
            tags.set(Some(page.project));
            match selected {
                None => {
                    tag.set(None);
                    view.set(ScreenView::NoTags);
                }
                Some(current) => {
                    tag.set(Some(current.clone()));
                    // The mount answer honours the same stale-response guard as
                    // every other status read: a tag switch inside this fetch
                    // drops it instead of repainting the previous tag's counts.
                    load_status.run(current);
                }
            }
        });
    });

    let on_tag_change = move |event: web_sys::Event| {
        let value = event_target_value(&event);
        if value.is_empty() || tag.get_untracked().as_deref() == Some(value.as_str()) {
            return;
        }
        tag.set(Some(value.clone()));
        load_status.run(value);
    };

    view! {
        <section data-testid="markdown-panel">
            <Card>
                <CardHeader>
                    <h2>"Markdown folder"</h2>
                    <CardHeaderDescription slot>
                        "The folder is plain text on disk; it is not covered by databaseEncryptionEnabled."
                    </CardHeaderDescription>
                </CardHeader>
                <select
                    data-testid="markdown-tag"
                    prop:value=move || tag.get().unwrap_or_default()
                    on:change=on_tag_change
                >
                    {move || {
                        tags.get()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|info| {
                                view! { <option value=info.tag.clone()>{info.tag.clone()}</option> }
                            })
                            .collect_view()
                    }}
                </select>
                {move || match view.get() {
                    ScreenView::Loading => view! {
                        <StateBlock
                            kind=BlockKind::Loading
                            message="Loading markdown status…"
                            testid="markdown-state"
                        />
                    }
                        .into_any(),
                    ScreenView::NoTags => view! {
                        <StateBlock
                            kind=BlockKind::Empty
                            message=MARKDOWN_NO_TAGS_COPY
                            testid="markdown-state"
                        />
                    }
                        .into_any(),
                    ScreenView::Disabled => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=MARKDOWN_DISABLED_COPY
                            testid="markdown-state"
                        />
                    }
                        .into_any(),
                    ScreenView::Unavailable => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=MARKDOWN_UNAVAILABLE_COPY
                            testid="markdown-state"
                        />
                    }
                        .into_any(),
                    ScreenView::Failed(message) => view! {
                        <StateBlock
                            kind=BlockKind::Error
                            message=message
                            testid="markdown-state"
                        />
                    }
                        .into_any(),
                    ScreenView::Ready { counts, report, failure } => {
                        let path = counts
                            .path
                            .clone()
                            .unwrap_or_else(|| "(not configured)".to_string());
                        let counts_text = counts_line(&counts);
                        let reconcile_text = reconcile_line(counts.last_reconcile_at);
                        let confirmable = confirm_token(&ScreenView::Ready {
                            counts: counts.clone(),
                            report: report.clone(),
                            failure: failure.clone(),
                        });
                        let report_view = report.map(|report| {
                            let (shown, more) = missing_preview(&report.missing, 10);
                            let summary = format!(
                                "scanned {} · upserted {} · unchanged {} · deleted {}",
                                report.scanned, report.upserted, report.unchanged, report.deleted
                            );
                            let errors = report.errors.clone();
                            let more_view = (more > 0).then(|| {
                                view! {
                                    <p data-testid="markdown-missing-more">
                                        {format!("and {more} more")}
                                    </p>
                                }
                            });
                            let errors_view = (!errors.is_empty()).then(|| {
                                view! {
                                    <ul data-testid="markdown-errors">
                                        {errors
                                            .into_iter()
                                            .map(|error| view! { <li>{error}</li> })
                                            .collect_view()}
                                    </ul>
                                }
                            });
                            view! {
                                <section data-testid="markdown-report">
                                    <p>{summary}</p>
                                    <ul data-testid="markdown-missing">
                                        {shown
                                            .into_iter()
                                            .map(|path| {
                                                view! {
                                                    <li data-testid="markdown-missing-row">{path}</li>
                                                }
                                            })
                                            .collect_view()}
                                    </ul>
                                    {more_view}
                                    {errors_view}
                                </section>
                            }
                        });
                        let confirm_view = confirmable.map(|(count, token)| {
                            view! {
                                <Button
                                    attr:data-testid="markdown-confirm"
                                    disabled=Signal::derive(move || in_flight.get())
                                    on_click=move |_| {
                                        let token = token.clone();
                                        if let Some(current) = tag.get_untracked() {
                                            confirm.run((current, token));
                                        }
                                    }
                                >
                                    {format!("Delete {count} indexed rows")}
                                </Button>
                            }
                        });
                        let failure_view = failure.map(|arm| {
                            view! {
                                <StateBlock
                                    kind=BlockKind::Error
                                    message=reindex_copy(&arm)
                                    testid="markdown-state"
                                />
                            }
                        });
                        view! {
                            <Table>
                                <TableHeader>
                                    <TableRow>
                                        <TableHeaderCell>"Folder"</TableHeaderCell>
                                        <TableHeaderCell>"Counts"</TableHeaderCell>
                                        <TableHeaderCell>"Last reconcile"</TableHeaderCell>
                                    </TableRow>
                                </TableHeader>
                                <TableBody>
                                    <TableRow>
                                        <TableCell>
                                            <span data-testid="markdown-path">{path}</span>
                                        </TableCell>
                                        <TableCell>
                                            <span data-testid="markdown-counts">{counts_text}</span>
                                        </TableCell>
                                        <TableCell>
                                            <span data-testid="markdown-reconcile-at">
                                                {reconcile_text}
                                            </span>
                                        </TableCell>
                                    </TableRow>
                                </TableBody>
                            </Table>
                            <p>
                                "The folder is re-scanned by a poll, not a filesystem watcher."
                            </p>
                            <Button
                                attr:data-testid="markdown-check"
                                on_click=move |_| {
                                    if let Some(current) = tag.get_untracked() {
                                        check.run(current);
                                    }
                                }
                            >
                                "Check folder"
                            </Button>
                            {deleted
                                .get()
                                .map(|count| {
                                    view! {
                                        <p>
                                            "Deleted indexed rows: "
                                            <span data-testid="markdown-deleted">
                                                {count.to_string()}
                                            </span>
                                        </p>
                                    }
                                })}
                            {report_view}
                            {confirm_view}
                            {failure_view}
                        }
                            .into_any()
                    }
                }}
            </Card>
        </section>
    }
}

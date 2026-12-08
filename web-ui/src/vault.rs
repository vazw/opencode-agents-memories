//! The read-only vault screen (W8d).
//!
//! Three layers:
//!
//! - **DTOs** mirroring `mem_web::api::dto`'s vault shapes (camelCase, unknown
//!   keys ignored). The wire calls the entry id `hash`; the route parameter is
//!   `{id}`.
//! - **Request specs** for the two pinned routes: the tag's metadata page and
//!   one entry's payload.
//! - **The outcome classifier**: `503` is the encryption refusal (the panel's
//!   own copy, never `ApiError`'s Display), `501` the documented unwired-port
//!   degrade, everything else a real failure.
//!
//! The tag comes from `GET /api/tags` — those rows are container tags, which is
//! exactly what `?tag=` takes — so this module carries no tag DTO of its own.

use leptos::prelude::*;
use serde::Deserialize;
use thaw::Button;

use crate::api::auth::{AuthContext, read_marker_token};
use crate::api::envelope::ApiError;
use crate::api_request::{self, RequestSpec};
use crate::core_screens::{TagInfo, TagsPage, list_tags_spec};
use crate::paths::{self, EndpointId};
use crate::screens::format_created_at;
use crate::state_block::{BlockKind, StateBlock};

/// The panel's own sentence for the encryption refusal: a diagnosis, the exact
/// remedy, and what the remedy costs.
///
/// Deliberately not `ApiError`'s Display: the two arms must be tellable apart
/// from the rendered text alone (`cannot be read` versus `server error 503`).
pub const VAULT_DISABLED_COPY: &str = "This verbatim tier cannot be read: database encryption is disabled, so the verbatim tier is never created. Set databaseEncryptionEnabled to true in your config; it covers every store, not just the verbatim tier, and enabling it migrates existing data with .pre-encrypt backups and no way back.";

/// The documented unwired-port (501) copy.
pub const VAULT_UNAVAILABLE_COPY: &str = "The verbatim tier is not available in this build.";

/// One vault entry's metadata, exactly as the list route sends it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultEntryDto {
    /// The entry id: 64 lowercase hex (the store's content hash).
    pub hash: String,
    /// Where the entry came from (`manual:…`, `session:…`).
    #[serde(default)]
    pub source_ref: String,
    /// The stored MIME type, when the caller supplied one.
    #[serde(default)]
    pub mime_type: Option<String>,
    /// The entry's byte count — the store's `length(content)`, never a preview.
    #[serde(default)]
    pub size_bytes: i64,
    /// Creation stamp (unix millis).
    #[serde(default)]
    pub created_at: i64,
    /// The writer's scope label.
    #[serde(default)]
    pub created_by: String,
}

/// A keyset cursor: the last row of the previous page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultCursorDto {
    pub created_at: i64,
    pub hash: String,
}

/// One metadata page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultListDto {
    #[serde(default)]
    pub entries: Vec<VaultEntryDto>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub next_cursor: Option<VaultCursorDto>,
}

/// One entry's metadata plus its base64 payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultEntryDetailDto {
    #[serde(flatten)]
    pub entry: VaultEntryDto,
    #[serde(default)]
    pub content_base64: String,
}

/// What one resolved tag's vault looks like right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultReady {
    /// The current metadata page, newest first.
    pub page: VaultListDto,
    /// The opened entry, when the user has opened one.
    pub detail: Option<VaultEntryDetailDto>,
}

/// The screen's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultOutcome {
    /// Before the first answer (mount only).
    Loading,
    /// The `503` encryption refusal, carrying the panel's own copy.
    EncryptionDisabled(&'static str),
    /// The documented `501` unwired-port degrade.
    Unavailable(&'static str),
    /// A real failure, carrying the bounded Display.
    Failed(String),
    /// A loaded page (and, once opened, one entry's payload).
    Ready(VaultReady),
}

/// The spec for one tag's metadata page.
///
/// `tag` is first in the query, so [`crate::api_request::build_url`] emits it
/// first (it preserves `query` order).
pub fn vault_list_spec(tag: &str, limit: usize, cursor: Option<(i64, &str)>) -> RequestSpec {
    let mut spec = RequestSpec::get(paths::endpoint(EndpointId::ListVaultEntries).template);
    spec.query.push(("tag".to_string(), tag.to_string()));
    spec.query.push(("limit".to_string(), limit.to_string()));
    if let Some((created_at, hash)) = cursor {
        spec.query
            .push(("beforeCreatedAt".to_string(), created_at.to_string()));
        spec.query
            .push(("beforeHash".to_string(), hash.to_string()));
    }
    spec
}

/// The spec for one entry's metadata plus payload.
pub fn vault_detail_spec(tag: &str, hash: &str) -> RequestSpec {
    let mut spec = RequestSpec::get(
        paths::PathTemplate::new(paths::endpoint(EndpointId::GetVaultEntry).template).fill(hash),
    );
    spec.query.push(("tag".to_string(), tag.to_string()));
    spec
}

/// Maps an [`ApiError`] onto the screen's outcome.
///
/// `503` is the encryption refusal, `501` the documented degrade; `500`, `404`,
/// a transport failure and a malformed body are all real failures.
pub fn vault_outcome(error: ApiError) -> VaultOutcome {
    match error {
        ApiError::Server { status: 503, .. } => {
            VaultOutcome::EncryptionDisabled(VAULT_DISABLED_COPY)
        }
        ApiError::Server { status: 501, .. } => VaultOutcome::Unavailable(VAULT_UNAVAILABLE_COPY),
        other => VaultOutcome::Failed(other.to_string()),
    }
}

/// The page size the panel asks for.
pub const VAULT_PAGE_LIMIT: usize = 50;

/// The leading 12 hex characters of an entry id — enough to tell rows apart
/// without wrapping the row.
pub fn short_hash(hash: &str) -> String {
    hash.chars().take(12).collect()
}

/// One row's metadata line.
pub fn entry_meta(entry: &VaultEntryDto) -> String {
    format!(
        "{} · {} · {} bytes · {}",
        entry.source_ref,
        format_created_at(entry.created_at),
        entry.size_bytes,
        entry.created_by
    )
}

/// The entry's payload as display text, or the fixed copy for a payload that is
/// not UTF-8 (a binary entry is never rendered as mojibake).
pub fn decoded_content(detail: &VaultEntryDetailDto) -> String {
    use base64::Engine;
    match base64::engine::general_purpose::STANDARD.decode(&detail.content_base64) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => format!(
                "This entry is binary ({} bytes); it has no text preview.",
                detail.entry.size_bytes
            ),
        },
        Err(_) => "This entry's payload could not be decoded.".to_string(),
    }
}

/// One metadata page for `tag` (or the next page after `cursor`).
pub async fn load_page(
    tag: &str,
    limit: usize,
    cursor: Option<(i64, &str)>,
    auth: &AuthContext,
) -> VaultOutcome {
    match api_request::request::<VaultListDto>(&vault_list_spec(tag, limit, cursor), auth).await {
        Ok(page) => VaultOutcome::Ready(VaultReady { page, detail: None }),
        Err(error) => vault_outcome(error),
    }
}

/// One entry's metadata plus payload.
pub async fn load_detail(
    tag: &str,
    hash: &str,
    auth: &AuthContext,
) -> Result<VaultEntryDetailDto, ApiError> {
    api_request::request::<VaultEntryDetailDto>(&vault_detail_spec(tag, hash), auth).await
}

/// The read-only vault panel.
///
/// Mount reads `GET /api/tags` once, selects the first project tag and fetches
/// that tag's page — the tag is resolved **before** [`vault_list_spec`] is
/// built, so a re-render never re-requests. The picker switches tags, Open
/// reads one entry's payload, and Load more appends the next keyset page.
///
/// Every outcome renders a `StateBlock` inside this section: the error arms
/// carry `state-error` and the 503 renders [`VAULT_DISABLED_COPY`], never
/// `ApiError`'s Display.
#[component]
pub fn VaultPanel() -> impl IntoView {
    let auth = AuthContext {
        local_token: read_marker_token(),
        basic: None,
    };
    let tags = RwSignal::new(None::<Vec<TagInfo>>);
    let tag = RwSignal::new(None::<String>);
    let outcome = RwSignal::new(None::<VaultOutcome>);

    let load_more = Callback::new({
        let auth = auth.clone();
        move |(page_tag, cursor): (String, Option<(i64, String)>)| {
            let auth = auth.clone();
            leptos::task::spawn_local(async move {
                let cursor = cursor.as_ref().map(|(at, hash)| (*at, hash.as_str()));
                match load_page(&page_tag, VAULT_PAGE_LIMIT, cursor, &auth).await {
                    VaultOutcome::Ready(next) => {
                        outcome.update(|slot| {
                            let Some(VaultOutcome::Ready(ready)) = slot else {
                                *slot = Some(VaultOutcome::Ready(next));
                                return;
                            };
                            ready.page.entries.extend(next.page.entries);
                            ready.page.has_more = next.page.has_more;
                            ready.page.next_cursor = next.page.next_cursor;
                        });
                    }
                    failure => outcome.set(Some(failure)),
                }
            });
        }
    });

    let open_entry = Callback::new({
        let auth = auth.clone();
        move |hash: String| {
            let Some(current) = tag.get_untracked() else {
                return;
            };
            let auth = auth.clone();
            leptos::task::spawn_local(async move {
                match load_detail(&current, &hash, &auth).await {
                    Ok(detail) => outcome.update(|slot| {
                        if let Some(VaultOutcome::Ready(ready)) = slot {
                            ready.detail = Some(detail);
                        }
                    }),
                    Err(error) => outcome.set(Some(vault_outcome(error))),
                }
            });
        }
    });

    // The picker replaces the page: the new fetch substitutes the whole
    // outcome, so the previous tag's rows and any open detail go with it. Load
    // more (:234-256) is the only append path. House pattern: `agents.rs:740-755`.
    let switch_tag = Callback::new({
        let auth = auth.clone();
        move |page_tag: String| {
            let auth = auth.clone();
            outcome.set(None); // Loading; drops the old page and the old detail
            leptos::task::spawn_local(async move {
                outcome.set(Some(
                    load_page(&page_tag, VAULT_PAGE_LIMIT, None, &auth).await,
                ));
            });
        }
    });

    Effect::new(move |_| {
        let auth = auth.clone();
        leptos::task::spawn_local(async move {
            let first = match api_request::request::<TagsPage>(&list_tags_spec(), &auth).await {
                Ok(page) => match page.project.first().map(|info| info.tag.clone()) {
                    Some(first) => {
                        tags.set(Some(page.project));
                        first
                    }
                    None => {
                        tags.set(Some(page.project));
                        outcome.set(Some(VaultOutcome::Ready(VaultReady::default())));
                        return;
                    }
                },
                Err(error) => {
                    outcome.set(Some(vault_outcome(error)));
                    return;
                }
            };
            tag.set(Some(first.clone()));
            outcome.set(Some(load_page(&first, VAULT_PAGE_LIMIT, None, &auth).await));
        });
    });

    let on_tag_change = move |event: web_sys::Event| {
        let value = event_target_value(&event);
        if value.is_empty() || tag.get_untracked().as_deref() == Some(value.as_str()) {
            return;
        }
        tag.set(Some(value.clone()));
        switch_tag.run(value);
    };

    view! {
        <section class="vault-screen" data-testid="vault-panel">
            <h2>"Verbatim"</h2>
            <div class="vault-toolbar">
                <span class="vault-hint">
                    "Text you marked with <verbatim> or <vault>, encrypted at rest, for the selected container tag. Read-only: nothing here is edited."
                </span>
                <select
                    data-testid="vault-tag"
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
            </div>
            {move || match outcome.get() {
                None | Some(VaultOutcome::Loading) => view! {
                    <StateBlock
                        kind=BlockKind::Loading
                        message="Loading verbatim…"
                        class="state-loading"
                        testid="vault-state"
                    />
                }
                    .into_any(),
                Some(VaultOutcome::EncryptionDisabled(copy)) => view! {
                    <StateBlock
                        kind=BlockKind::Error
                        message=copy
                        class="state-error"
                        testid="vault-state"
                    />
                }
                    .into_any(),
                Some(VaultOutcome::Unavailable(copy)) => view! {
                    <StateBlock
                        kind=BlockKind::Error
                        message=copy
                        class="state-error"
                        testid="vault-state"
                    />
                }
                    .into_any(),
                Some(VaultOutcome::Failed(message)) => view! {
                    <StateBlock
                        kind=BlockKind::Error
                        message=message
                        class="state-error"
                        testid="vault-state"
                    />
                }
                    .into_any(),
                Some(VaultOutcome::Ready(ready)) if ready.page.entries.is_empty() => view! {
                    <StateBlock
                        kind=BlockKind::Empty
                        message="No verbatim entries for this tag."
                        class="state-empty"
                        testid="vault-state"
                    />
                }
                    .into_any(),
                Some(VaultOutcome::Ready(ready)) => {
                    let cursor = ready.page.next_cursor.clone();
                    let has_more = ready.page.has_more;
                    view! {
                        <ul class="vault-list">
                            {ready
                                .page
                                .entries
                                .into_iter()
                                .map(|entry| {
                                    let hash = entry.hash.clone();
                                    let short = short_hash(&entry.hash);
                                    let meta = entry_meta(&entry);
                                    view! {
                                        <li class="vault-row">
                                            <div>
                                                <code class="vault-hash">{short}</code>
                                                <span class="vault-meta">{meta}</span>
                                            </div>
                                            <Button on_click=move |_| open_entry.run(hash.clone())>
                                                "Open"
                                            </Button>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                        {has_more
                            .then(|| {
                                view! {
                                    <Button on_click=move |_| {
                                        if let (Some(current), Some(next)) = (
                                            tag.get_untracked(),
                                            cursor.clone(),
                                        ) {
                                            load_more.run((current, Some((next.created_at, next.hash))));
                                        }
                                    }>"Load more"</Button>
                                }
                            })}
                        {ready
                            .detail
                            .map(|detail| {
                                view! {
                                    <section class="vault-detail" data-testid="vault-detail">
                                        <pre class="vault-content">{decoded_content(&detail)}</pre>
                                    </section>
                                }
                            })}
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

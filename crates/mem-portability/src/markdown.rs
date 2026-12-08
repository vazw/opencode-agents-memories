//! The Markdown memory backend, phase 1: a folder of `.md` notes is the
//! authoritative source for the `memories` rows it owns, the shard is a
//! rebuildable index, and a vanished note is only ever *reported* — deletion
//! needs an explicit confirmation token bound to the exact missing set, the
//! exact (canonicalized) root and the exact container tag.
//!
//! This module hosts the walker, the note parser and the [`Reconciler`]. The
//! production wiring (`ProductionFacts` over a `ShardManager`) lives in
//! `mem-web`; the root's `src/markdown_port.rs` binds the two together.
//!
//! Security posture, stated plainly: `markdownPath` is plaintext in the user's
//! own tree. It is NOT the encrypted verbatim tier, and `databaseEncryption`
//! never governed it. Reconcile embeds note bodies with the *configured*
//! embedder, so a remote `embeddingApiUrl` sends note text off the machine.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mem_embed::embedder::Embedder;

use crate::bundle::ExportedMemory;
use crate::facts::FactStore;

/// The markdown backend's failure surface.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum MarkdownError {
    /// A second concurrent reconcile was attempted (never queued).
    #[error("a markdown reconcile is already running")]
    Busy,
    /// The supplied confirmation token does not match the current missing set.
    #[error("confirmation does not match the current missing set")]
    ConfirmationMismatch,
    /// The markdown backend is not enabled in this configuration. The CLI and
    /// the REST reindex route both answer this as an ordinary business refusal
    /// (the token is never the reason).
    #[error("markdown backend is not enabled")]
    NotEnabled,
    /// The durable-fact store refused an operation.
    #[error("markdown store error: {0}")]
    Store(String),
    /// The embedder refused an operation.
    #[error("markdown embed error: {0}")]
    Embed(String),
    /// A `spawn_blocking` task failed (panic or runtime shutdown). The folder
    /// work runs off the async worker, so its join error needs a carrier.
    #[error("markdown background task failed: {0}")]
    TaskFailed(String),
}

/// The filesystem seam the parser reads through (tests inject failures).
pub trait NoteReader: Send + Sync {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
}

/// The production reader: a plain `std::fs::read`.
#[derive(Debug, Default, Clone, Copy)]
pub struct FsNoteReader;

impl NoteReader for FsNoteReader {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }
}

/// The directory-walk seam, the read seam's counterpart.
///
/// The walk is the pass's second blocking stage, and it has no other
/// observation point: a test double can make it take a known time so the
/// caller can prove which thread ran it. Production is [`FsWalker`].
pub trait DirWalker: Send + Sync {
    fn walk(&self, root: &Path) -> Walk;
}

/// The production walker: [`list_notes`].
#[derive(Debug, Default, Clone, Copy)]
pub struct FsWalker;

impl DirWalker for FsWalker {
    fn walk(&self, root: &Path) -> Walk {
        list_notes(root)
    }
}

/// One note found by the walk: its absolute path and its exact, forward-slashed
/// UTF-8 root-relative path (the row's `markdownRelPath`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteFile {
    pub absolute: PathBuf,
    pub rel_path: String,
}

/// One per-file or per-directory degrade (display text may be lossy; the
/// indexed `markdownRelPath` never is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkError {
    /// The offending path, rendered lossily for display only.
    pub path: String,
    pub message: String,
}

/// The result of one folder walk.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Walk {
    /// The indexable notes (every successful directory enumerated).
    pub notes: Vec<NoteFile>,
    /// Per-file / per-directory degrades. A note named with invalid UTF-8
    /// lands here and is never indexed.
    pub errors: Vec<WalkError>,
    /// `false` when any directory could not be enumerated (open or iteration
    /// error). A tree you cannot see is never a tree whose notes you may
    /// delete, so this gates the missing set and the confirmation token.
    pub complete: bool,
}

/// Directory names never descended into, in addition to every dotted name.
const SKIPPED_DIRS: [&str; 1] = ["node_modules"];

/// Walks `root` for `.md` notes, skipping dotted entries, VCS/dependency
/// directories, non-`.md` files and every symlink (a symlink is a containment
/// escape). Only a successful enumeration of every directory sets
/// [`Walk::complete`].
pub fn list_notes(root: &Path) -> Walk {
    let mut walk = Walk {
        complete: true,
        ..Walk::default()
    };
    let mut components: Vec<String> = Vec::new();
    walk_dir(root, &mut components, &mut walk);
    walk.notes.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    walk
}

fn walk_dir(root: &Path, components: &mut Vec<String>, walk: &mut Walk) {
    let dir = components
        .iter()
        .fold(root.to_path_buf(), |path, part| path.join(part));

    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) => {
            walk.complete = false;
            walk.errors.push(WalkError {
                path: dir.to_string_lossy().into_owned(),
                message: error.to_string(),
            });
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                walk.complete = false;
                walk.errors.push(WalkError {
                    path: dir.to_string_lossy().into_owned(),
                    message: error.to_string(),
                });
                continue;
            }
        };

        let name = entry.file_name();
        // Symlinks are never followed: `file_type` does not traverse them.
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                walk.complete = false;
                walk.errors.push(WalkError {
                    path: entry.path().to_string_lossy().into_owned(),
                    message: error.to_string(),
                });
                continue;
            }
        };
        if file_type.is_symlink() {
            continue;
        }

        let name_str = match name.to_str() {
            Some(name) => name,
            None => {
                // A non-UTF-8 name cannot become an exact `markdownRelPath`.
                // A file is safely skipped; a directory hides notes we cannot
                // address, so the walk is incomplete (no missing set).
                if file_type.is_dir() {
                    walk.complete = false;
                }
                walk.errors.push(WalkError {
                    path: entry.path().to_string_lossy().into_owned(),
                    message: "file name is not valid UTF-8".to_string(),
                });
                continue;
            }
        };

        if name_str.starts_with('.') || SKIPPED_DIRS.contains(&name_str) {
            continue;
        }

        if file_type.is_dir() {
            components.push(name_str.to_string());
            walk_dir(root, components, walk);
            components.pop();
        } else if file_type.is_file() && name_str.ends_with(".md") {
            let mut rel = String::new();
            for part in components.iter() {
                rel.push_str(part);
                rel.push('/');
            }
            rel.push_str(name_str);
            walk.notes.push(NoteFile {
                absolute: entry.path(),
                rel_path: rel,
            });
        }
    }
}

/// One parsed note: its optional frontmatter id, the body to embed and the raw
/// bytes whose sha256 is the content-hash discriminator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNote {
    /// The frontmatter `id` when present and non-blank.
    pub id: Option<String>,
    /// The note body (frontmatter block removed).
    pub content: String,
    /// The raw file bytes (the content hash is over these).
    pub raw: Vec<u8>,
}

/// Reads and parses one note through `reader`. An unreadable file, or content
/// that is not UTF-8, is an error (never a silent skip or deletion).
pub fn parse_note(note: &NoteFile, reader: &dyn NoteReader) -> io::Result<ParsedNote> {
    let raw = reader.read(&note.absolute)?;
    let text = String::from_utf8(raw.clone()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "note content is not valid UTF-8",
        )
    })?;
    let (frontmatter, content) = split_frontmatter(&text);
    let id = frontmatter.and_then(frontmatter_id);
    Ok(ParsedNote {
        id,
        content: content.to_string(),
        raw,
    })
}

/// Splits an optional leading `---` frontmatter block from the body.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let rest = match text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    {
        Some(rest) => rest,
        None => return (None, text),
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let marker = line.trim_end_matches(['\r', '\n']);
        if marker == "---" {
            let end = offset + line.len();
            return (Some(&rest[..offset]), &rest[end..]);
        }
        offset += line.len();
    }
    (None, text)
}

/// Reads the `id:` line from a frontmatter block (first non-blank wins).
fn frontmatter_id(frontmatter: &str) -> Option<String> {
    for line in frontmatter.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() == "id" {
            let value = value.trim().trim_matches(['"', '\'']).trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Confirmation token
// ---------------------------------------------------------------------------

/// A compare-and-swap over the exact missing set: `n` items under one
/// canonical root and one container tag, with the first 8 hex of a SHA-256 over
/// the injective byte material.
///
/// The wire form is `"{n}:{first8}"`. The encoding uses `\0` separators and
/// `OsStr::as_encoded_bytes`, so it is injective over `(count, root, tag, sorted
/// paths)` — never `display()` (which replaces invalid UTF-8) and never a
/// joined string (whose `\n` separators collide).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationToken {
    pub n: usize,
    pub first8: String,
}

impl ConfirmationToken {
    /// The only place a token is minted or recomputed. `canonical_root` is
    /// already canonicalized.
    pub fn for_paths(canonical_root: &Path, container_tag: &str, paths: &[&str]) -> Self {
        let mut sorted: Vec<&str> = paths.to_vec();
        sorted.sort_unstable();

        let mut material: Vec<u8> = Vec::new();
        material.extend_from_slice(sorted.len().to_string().as_bytes());
        material.push(0);
        material.extend_from_slice(canonical_root.as_os_str().as_encoded_bytes());
        material.push(0);
        material.extend_from_slice(container_tag.as_bytes());
        material.push(0);
        for path in &sorted {
            material.extend_from_slice(path.as_bytes());
            material.push(0);
        }

        let hex = mem_core::sha256::hex(&mem_core::sha256::digest(&material));
        Self {
            n: sorted.len(),
            first8: hex[..8].to_string(),
        }
    }

    /// The wire form both the CLI and the REST DTO carry.
    pub fn wire(&self) -> String {
        format!("{}:{}", self.n, self.first8)
    }
}

// ---------------------------------------------------------------------------
// Reports
// ---------------------------------------------------------------------------

/// One reconcile pass's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Notes seen on disk this pass.
    pub scanned: usize,
    /// Notes indexed (inserted, re-inserted or relocated).
    pub upserted: usize,
    /// Notes skipped because content hash and path already match.
    pub unchanged: usize,
    /// Rows removed because their file vanished — only on a confirmed pass.
    pub deleted: usize,
    /// The exact root-relative paths of vanished notes (empty unless the walk
    /// was complete).
    pub missing_on_disk: Vec<String>,
    /// Per-file / per-directory degrades.
    pub errors: Vec<String>,
    /// The confirmation token, present iff `missing_on_disk` is non-empty.
    pub confirmation: Option<String>,
}

/// A read-only status snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownStatus {
    pub file_count: usize,
    pub indexed_count: usize,
    pub missing_count: usize,
}

// ---------------------------------------------------------------------------
// Reconciler
// ---------------------------------------------------------------------------

/// The single-flight reconciler over a [`FactStore`] and an [`Embedder`].
pub struct Reconciler {
    facts: Arc<dyn FactStore>,
    embedder: Arc<dyn Embedder>,
    walker: Arc<dyn DirWalker>,
    reader: Arc<dyn NoteReader>,
    in_flight: AtomicBool,
}

/// The result of the blocking walk: the folder listing plus the canonicalized
/// root (or the error that left it `None`).
struct WalkedTree {
    walk: Walk,
    canonical_root: Option<PathBuf>,
    canonical_error: Option<String>,
}

/// The walk and the canonicalize, on the blocking pool.
///
/// The walker's `read_dir` and `canonicalize` are synchronous: run inline in an
/// `async fn` they hold one runtime worker for the whole walk. The poll shares
/// its runtime with the web server, so an inline walk stalls request handling
/// for the duration of a full reconcile.
async fn walk_off_worker(
    root: PathBuf,
    walker: Arc<dyn DirWalker>,
) -> Result<WalkedTree, MarkdownError> {
    tokio::task::spawn_blocking(move || {
        let walk = walker.walk(&root);
        match std::fs::canonicalize(&root) {
            Ok(path) => WalkedTree {
                walk,
                canonical_root: Some(path),
                canonical_error: None,
            },
            Err(error) => WalkedTree {
                walk,
                canonical_root: None,
                canonical_error: Some(format!("{}: {error}", root.display())),
            },
        }
    })
    .await
    .map_err(|error| MarkdownError::TaskFailed(error.to_string()))
}

/// Every note read and parse, on the blocking pool: the read + hash of every
/// file, every pass, is exactly the work the async worker must not do.
async fn prepare_off_worker(
    notes: Vec<NoteFile>,
    reader: Arc<dyn NoteReader>,
) -> Result<(Vec<PreparedNote>, Vec<String>), MarkdownError> {
    tokio::task::spawn_blocking(move || {
        let mut prepared: Vec<PreparedNote> = Vec::with_capacity(notes.len());
        let mut errors: Vec<String> = Vec::new();
        for note in &notes {
            match parse_note(note, reader.as_ref()) {
                Ok(parsed) => {
                    let hash = mem_core::sha256::hex(&mem_core::sha256::digest(&parsed.raw));
                    let id = parsed.id.unwrap_or_else(|| derived_id(&note.rel_path));
                    prepared.push(PreparedNote {
                        rel_path: note.rel_path.clone(),
                        id,
                        hash,
                        content: parsed.content,
                    });
                }
                Err(error) => errors.push(format!("{}: {error}", note.absolute.display())),
            }
        }
        (prepared, errors)
    })
    .await
    .map_err(|error| MarkdownError::TaskFailed(error.to_string()))
}

impl Reconciler {
    pub fn new(facts: Arc<dyn FactStore>, embedder: Arc<dyn Embedder>) -> Self {
        Self {
            facts,
            embedder,
            walker: Arc::new(FsWalker),
            reader: Arc::new(FsNoteReader),
            in_flight: AtomicBool::new(false),
        }
    }

    /// Replaces the file reader (the injected-failure test seam).
    pub fn with_note_reader(mut self, reader: Arc<dyn NoteReader>) -> Self {
        self.reader = reader;
        self
    }

    /// Replaces the directory walker (the gated-walk test seam, the reader
    /// seam's counterpart).
    pub fn with_dir_walker(mut self, walker: Arc<dyn DirWalker>) -> Self {
        self.walker = walker;
        self
    }

    /// One reconcile pass. `confirm: None` never deletes; `Some(token)` deletes
    /// exactly the vanished rows, and only when the token matches the current
    /// missing set, root and tag — otherwise [`MarkdownError::ConfirmationMismatch`]
    /// with zero writes.
    pub async fn reconcile(
        &self,
        root: &Path,
        container_tag: &str,
        confirm: Option<&str>,
    ) -> Result<ReconcileReport, MarkdownError> {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(MarkdownError::Busy);
        }
        let _guard = FlightGuard(&self.in_flight);
        self.reconcile_inner(root, container_tag, confirm).await
    }

    async fn reconcile_inner(
        &self,
        root: &Path,
        container_tag: &str,
        confirm: Option<&str>,
    ) -> Result<ReconcileReport, MarkdownError> {
        let mut errors: Vec<String> = Vec::new();

        let walked = walk_off_worker(root.to_path_buf(), Arc::clone(&self.walker)).await?;
        for error in &walked.walk.errors {
            errors.push(format!("{}: {}", error.path, error.message));
        }
        if let Some(error) = walked.canonical_error {
            errors.push(error);
        }
        let walk = walked.walk;
        let canonical_root = walked.canonical_root;
        let complete = walk.complete && canonical_root.is_some();

        // A note is "seen" even when its parse fails.
        let seen: HashSet<String> = walk
            .notes
            .iter()
            .map(|note| note.rel_path.clone())
            .collect();
        let (prepared, read_errors) =
            prepare_off_worker(walk.notes.clone(), Arc::clone(&self.reader)).await?;
        errors.extend(read_errors);

        let rows = self
            .facts
            .list_memories(container_tag)
            .await
            .map_err(|error| MarkdownError::Store(error.to_string()))?;

        let mut row_by_path: BTreeMap<String, ExportedMemory> = BTreeMap::new();
        let mut row_by_id: BTreeMap<String, ExportedMemory> = BTreeMap::new();
        for row in &rows {
            if let Some(rel) = markdown_rel_path(row) {
                row_by_path.entry(rel).or_insert_with(|| row.clone());
                row_by_id
                    .entry(row.id.clone())
                    .or_insert_with(|| row.clone());
            }
        }

        // Classify every note read-only, then decide the missing set and the
        // token before the first write (a mismatch must write nothing).
        let mut actions: Vec<Action> = Vec::with_capacity(prepared.len());
        let mut handled: HashSet<String> = HashSet::new();
        for note in &prepared {
            if let Some(row) = row_by_path.get(&note.rel_path) {
                if stored_hash(row).as_deref() == Some(note.hash.as_str()) {
                    actions.push(Action::Unchanged);
                } else {
                    actions.push(Action::Changed {
                        old_id: row.id.clone(),
                    });
                }
            } else if let Some(row) = row_by_id.get(&note.id) {
                if let Some(rel) = markdown_rel_path(row) {
                    handled.insert(rel);
                }
                actions.push(Action::Relocated {
                    old_id: row.id.clone(),
                });
            } else if self
                .facts
                .memory_exists(&note.id, container_tag)
                .await
                .map_err(|error| MarkdownError::Store(error.to_string()))?
            {
                // A private-marked row hidden by the listing: count unchanged,
                // never reinsert (its edits are not picked up in phase 1).
                actions.push(Action::Unchanged);
            } else {
                actions.push(Action::Insert);
            }
        }

        let mut missing_on_disk: Vec<String> = Vec::new();
        if complete {
            for row in &rows {
                if let Some(rel) = markdown_rel_path(row)
                    && !seen.contains(&rel)
                    && !handled.contains(&rel)
                {
                    missing_on_disk.push(rel);
                }
            }
            missing_on_disk.sort();
        }

        let missing_refs: Vec<&str> = missing_on_disk.iter().map(String::as_str).collect();
        let expected = canonical_root
            .as_deref()
            // A token exists iff a note vanished: there is nothing to confirm
            // in a fully present folder, so no token is minted there.
            .filter(|_| complete && !missing_on_disk.is_empty())
            .map(|root| ConfirmationToken::for_paths(root, container_tag, &missing_refs));
        let delete_allowed = match confirm {
            Some(supplied) => match &expected {
                Some(expected_token) if supplied == expected_token.wire() => true,
                _ => return Err(MarkdownError::ConfirmationMismatch),
            },
            None => false,
        };

        let needs_embed = actions
            .iter()
            .any(|action| !matches!(action, Action::Unchanged));
        if needs_embed {
            self.embedder
                .warmup()
                .await
                .map_err(|error| MarkdownError::Embed(error.to_string()))?;
        }

        let mut upserted = 0;
        let mut unchanged = 0;
        for (note, action) in prepared.iter().zip(actions.iter()) {
            match action {
                Action::Unchanged => unchanged += 1,
                Action::Changed { old_id } => {
                    self.facts
                        .delete_memory(old_id, container_tag)
                        .await
                        .map_err(|error| MarkdownError::Store(error.to_string()))?;
                    self.insert_note(container_tag, note).await?;
                    upserted += 1;
                }
                Action::Relocated { old_id } => {
                    self.facts
                        .delete_memory(old_id, container_tag)
                        .await
                        .map_err(|error| MarkdownError::Store(error.to_string()))?;
                    self.insert_note(container_tag, note).await?;
                    upserted += 1;
                }
                Action::Insert => {
                    self.insert_note(container_tag, note).await?;
                    upserted += 1;
                }
            }
        }

        let mut deleted = 0;
        if delete_allowed {
            for rel in &missing_on_disk {
                let Some(row) = row_by_path.get(rel) else {
                    continue;
                };
                self.facts
                    .delete_memory(&row.id, container_tag)
                    .await
                    .map_err(|error| MarkdownError::Store(error.to_string()))?;
                deleted += 1;
            }
        }

        Ok(ReconcileReport {
            scanned: walk.notes.len(),
            upserted,
            unchanged,
            deleted,
            missing_on_disk,
            errors,
            confirmation: expected.map(|token| token.wire()),
        })
    }

    async fn insert_note(
        &self,
        container_tag: &str,
        note: &PreparedNote,
    ) -> Result<(), MarkdownError> {
        let embedding = self
            .embedder
            .embed(&note.content)
            .await
            .map_err(|error| MarkdownError::Embed(error.to_string()))?;
        let row = build_row(note);
        let metadata_json =
            serde_json::to_string(&row.metadata).unwrap_or_else(|_| "{}".to_string());
        self.facts
            .insert_memory(container_tag, row, embedding, None, metadata_json)
            .await
            .map_err(|error| MarkdownError::Store(error.to_string()))
    }

    /// A read-only status snapshot under the same walk-completeness invariant.
    pub async fn status(
        &self,
        root: &Path,
        container_tag: &str,
    ) -> Result<MarkdownStatus, MarkdownError> {
        let walked = walk_off_worker(root.to_path_buf(), Arc::clone(&self.walker)).await?;
        let walk = walked.walk;
        let canonical_ok = walked.canonical_root.is_some() && walked.canonical_error.is_none();
        let rows = self
            .facts
            .list_memories(container_tag)
            .await
            .map_err(|error| MarkdownError::Store(error.to_string()))?;

        let indexed_count = rows
            .iter()
            .filter(|row| markdown_rel_path(row).is_some())
            .count();
        let missing_count = if walk.complete && canonical_ok {
            let seen: HashSet<&str> = walk
                .notes
                .iter()
                .map(|note| note.rel_path.as_str())
                .collect();
            rows.iter()
                .filter_map(markdown_rel_path)
                .filter(|rel| !seen.contains(rel.as_str()))
                .count()
        } else {
            0
        };

        Ok(MarkdownStatus {
            file_count: walk.notes.len(),
            indexed_count,
            missing_count,
        })
    }
}

/// Resets the single-flight flag on every exit path.
struct FlightGuard<'a>(&'a AtomicBool);

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// One parsed note, ready to be classified and indexed.
struct PreparedNote {
    rel_path: String,
    id: String,
    hash: String,
    content: String,
}

/// The read-only classification of one note.
enum Action {
    Unchanged,
    Changed { old_id: String },
    Relocated { old_id: String },
    Insert,
}

/// `md_` + the first 16 hex of `sha256(relPath)` (upstream's derived id).
fn derived_id(rel_path: &str) -> String {
    let digest = mem_core::sha256::digest(rel_path.as_bytes());
    format!("md_{}", &mem_core::sha256::hex(&digest)[..16])
}

/// The row's `markdownRelPath`, when it carries one.
fn markdown_rel_path(row: &ExportedMemory) -> Option<String> {
    row.metadata
        .as_ref()
        .and_then(|metadata| metadata.get("markdownRelPath"))
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

/// The row's stored `markdownContentHash`, when present.
fn stored_hash(row: &ExportedMemory) -> Option<String> {
    row.metadata
        .as_ref()
        .and_then(|metadata| metadata.get("markdownContentHash"))
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

/// Builds the row a note indexes to.
fn build_row(note: &PreparedNote) -> ExportedMemory {
    let now = chrono::Utc::now().timestamp_millis();
    let mut metadata: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    metadata.insert(
        "markdownRelPath".to_string(),
        serde_json::Value::String(note.rel_path.clone()),
    );
    metadata.insert(
        "markdownContentHash".to_string(),
        serde_json::Value::String(note.hash.clone()),
    );
    metadata.insert(
        "source".to_string(),
        serde_json::Value::String("markdown".to_string()),
    );
    ExportedMemory {
        id: note.id.clone(),
        content: note.content.clone(),
        memory_type: Some("note".to_string()),
        tags: None,
        created_at: now,
        updated_at: Some(now),
        is_pinned: None,
        metadata: Some(metadata),
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
    }
}

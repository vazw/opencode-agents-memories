//! The Markdown-folder reconcile suite (blueprint 20261208-1103-markdown-vault-r5).
//!
//! Phase 1 makes a user-owned folder of `.md` notes a rebuildable index over
//! the `memories` shards: report-only deletion (a vanished note is reported,
//! never deleted without a byte-exact scope-bound confirmation token), a
//! content-hash discriminator for in-place edits, and a walk-completeness
//! invariant (an unreadable subtree clears the missing set and the token).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mem_embed::embedder::{BoxFuture, Embedder};
use mem_embed::error::EmbedError;
use mem_portability::bundle::ExportedMemory;
use mem_portability::facts::FactStore;
use mem_portability::markdown::{
    ConfirmationToken, DirWalker, FsNoteReader, FsWalker, NoteFile, NoteReader, ReconcileReport,
    Reconciler, Walk, list_notes, parse_note,
};
use mem_portability::{MarkdownError, PortabilityError};
use serde_json::Value;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique scratch directory removed on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "opencode-mem-markdown-{label}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("scratch dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.path.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent dir");
        }
        std::fs::write(path, content).expect("write fixture file");
    }

    fn remove(&self, rel: &str) {
        std::fs::remove_file(self.path.join(rel)).expect("remove fixture file");
    }

    fn canonical(&self) -> PathBuf {
        std::fs::canonicalize(&self.path).expect("canonical scratch dir")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A test may have chmod-000'd a subtree; restore so the drop is clean.
        let _ = std::fs::set_permissions(
            self.path.join("sub"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        );
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

/// The fixed-vector embedder that counts `embed` calls.
#[derive(Default)]
struct CountingEmbedder {
    calls: AtomicUsize,
}

impl CountingEmbedder {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Embedder for CountingEmbedder {
    fn warmup(&self) -> BoxFuture<'_, Result<(), EmbedError>> {
        Box::pin(async { Ok(()) })
    }

    fn embed(&self, _text: &str) -> BoxFuture<'_, Result<Vec<f32>, EmbedError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(vec![1.0, 0.0, 0.0, 0.0]) })
    }
}

/// A reader that answers `EACCES` for exactly one absolute path.
struct FailingReader {
    fail: PathBuf,
}

impl NoteReader for FailingReader {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if path == self.fail {
            return Err(io::Error::from_raw_os_error(13));
        }
        std::fs::read(path)
    }
}

/// A one-shot parking gate the concurrent-reconcile test drives.
#[derive(Default)]
struct Park {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

/// The in-memory durable-fact store.
#[derive(Default)]
struct FakeFacts {
    rows: Mutex<Vec<(String, ExportedMemory)>>,
    /// Ids that `memory_exists` reports but `list_memories` omits (the
    /// private-row case).
    hidden: Mutex<BTreeSet<(String, String)>>,
    inserts: AtomicUsize,
    deletes: AtomicUsize,
    park: Mutex<Option<Arc<Park>>>,
}

impl FakeFacts {
    fn seed(&self, tag: &str, memory: ExportedMemory) {
        self.rows
            .lock()
            .expect("rows lock")
            .push((tag.to_string(), memory));
    }

    fn hide(&self, tag: &str, id: &str) {
        self.hidden
            .lock()
            .expect("hidden lock")
            .insert((tag.to_string(), id.to_string()));
    }

    fn rows_for(&self, tag: &str) -> usize {
        self.rows
            .lock()
            .expect("rows lock")
            .iter()
            .filter(|(row_tag, _)| row_tag == tag)
            .count()
    }

    fn inserts(&self) -> usize {
        self.inserts.load(Ordering::SeqCst)
    }

    fn deletes(&self) -> usize {
        self.deletes.load(Ordering::SeqCst)
    }

    fn park_next_list(&self) -> Arc<Park> {
        let park = Arc::new(Park::default());
        *self.park.lock().expect("park lock") = Some(park.clone());
        park
    }
}

#[async_trait::async_trait]
impl FactStore for FakeFacts {
    async fn list_memories(
        &self,
        container_tag: &str,
    ) -> Result<Vec<ExportedMemory>, PortabilityError> {
        let park = self.park.lock().expect("park lock").clone();
        if let Some(park) = park {
            park.entered.notify_one();
            park.release.notified().await;
        }
        let hidden = self.hidden.lock().expect("hidden lock").clone();
        Ok(self
            .rows
            .lock()
            .expect("rows lock")
            .iter()
            .filter(|(tag, _memory)| tag == container_tag)
            .filter(|(_, memory)| !hidden.contains(&(container_tag.to_string(), memory.id.clone())))
            .map(|(_, memory)| memory.clone())
            .collect())
    }

    async fn memory_exists(&self, id: &str, container_tag: &str) -> Result<bool, PortabilityError> {
        let hidden = self.hidden.lock().expect("hidden lock").clone();
        if hidden.contains(&(container_tag.to_string(), id.to_string())) {
            return Ok(true);
        }
        Ok(self
            .rows
            .lock()
            .expect("rows lock")
            .iter()
            .any(|(tag, memory)| tag == container_tag && memory.id == id))
    }

    async fn insert_memory(
        &self,
        target_tag: &str,
        memory: ExportedMemory,
        _embedding: Vec<f32>,
        _tags_embedding: Option<Vec<f32>>,
        _metadata_json: String,
    ) -> Result<(), PortabilityError> {
        self.inserts.fetch_add(1, Ordering::SeqCst);
        self.rows
            .lock()
            .expect("rows lock")
            .push((target_tag.to_string(), memory));
        Ok(())
    }

    async fn delete_memory(&self, id: &str, container_tag: &str) -> Result<(), PortabilityError> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        let mut rows = self.rows.lock().expect("rows lock");
        let before = rows.len();
        rows.retain(|(tag, memory)| !(tag == container_tag && memory.id == id));
        if rows.len() == before {
            return Err(PortabilityError::Store(format!(
                "memory {id} not found in {container_tag}"
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------------

const TAG: &str = "opencode_project_test_hash";

fn derived_id(rel_path: &str) -> String {
    let digest = mem_core::sha256::digest(rel_path.as_bytes());
    format!("md_{}", &mem_core::sha256::hex(&digest)[..16])
}

fn sha256_hex(content: &str) -> String {
    mem_core::sha256::hex(&mem_core::sha256::digest(content.as_bytes()))
}

/// An `ExportedMemory` row as the reconciler would have written it.
fn indexed_row(rel_path: &str, content: &str) -> ExportedMemory {
    let mut metadata = BTreeMap::new();
    metadata.insert(
        "markdownRelPath".to_string(),
        Value::String(rel_path.to_string()),
    );
    metadata.insert(
        "markdownContentHash".to_string(),
        Value::String(sha256_hex(content)),
    );
    metadata.insert("source".to_string(), Value::String("markdown".to_string()));
    ExportedMemory {
        id: derived_id(rel_path),
        content: content.to_string(),
        memory_type: Some("note".to_string()),
        tags: None,
        created_at: 1,
        updated_at: Some(1),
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

fn reconciler(facts: Arc<FakeFacts>, embedder: Arc<CountingEmbedder>) -> Reconciler {
    Reconciler::new(facts, embedder)
}

async fn reconcile(
    reconciler: &Reconciler,
    root: &Path,
    confirm: Option<&str>,
) -> Result<ReconcileReport, MarkdownError> {
    reconciler.reconcile(root, TAG, confirm).await
}

// ---------------------------------------------------------------------------
// Step 2 — walker + parser
// ---------------------------------------------------------------------------

#[test]
fn test_parse_note_reads_the_frontmatter_id() {
    let dir = TempDir::new("parse-id");
    dir.write(
        "with-id.md",
        "---\nid: note-1\ntitle: A note\n---\n\nBody text.\n",
    );
    dir.write("bare.md", "Just a body, no frontmatter.\n");

    let with_id = NoteFile {
        absolute: dir.path().join("with-id.md"),
        rel_path: "with-id.md".to_string(),
    };
    let bare = NoteFile {
        absolute: dir.path().join("bare.md"),
        rel_path: "bare.md".to_string(),
    };
    let reader = FsNoteReader;

    let parsed = parse_note(&with_id, &reader).expect("a readable note parses");
    assert_eq!(parsed.id.as_deref(), Some("note-1"));

    let parsed = parse_note(&bare, &reader).expect("a bare note parses");
    assert_eq!(parsed.id, None, "a note without frontmatter has no id");
}

#[test]
fn test_walker_skips_dotted_git_node_modules_non_md_and_symlinks() {
    let dir = TempDir::new("walk");
    let outside = TempDir::new("walk-outside");
    outside.write("escape-target.md", "external\n");

    dir.write(".obsidian/a.md", "dotted\n");
    dir.write(".git/b.md", "git\n");
    dir.write("node_modules/c.md", "deps\n");
    dir.write("keep.md", "kept\n");
    dir.write("note.txt", "not markdown\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("escape-target.md"),
        dir.path().join("escape.md"),
    )
    .expect("symlink fixture");

    let walk = list_notes(dir.path());
    assert_eq!(
        walk.notes.len(),
        1,
        "exactly one note must survive the skip rules, got: {:?}",
        walk.notes.iter().map(|n| &n.rel_path).collect::<Vec<_>>()
    );
    assert_eq!(walk.notes[0].rel_path, "keep.md");
}

// ---------------------------------------------------------------------------
// Step 3 — report-only reconcile, hash decision, walk completeness
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_reconcile_reports_missing_notes_and_deletes_nothing() {
    let dir = TempDir::new("report-missing");
    dir.write("n1.md", "one\n");
    dir.write("n2.md", "two\n");
    dir.write("n3.md", "three\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    assert_eq!(facts.rows_for(TAG), 3);

    dir.remove("n2.md");
    let report = reconcile(&rec, dir.path(), None)
        .await
        .expect("report pass");

    assert_eq!(report.missing_on_disk, vec!["n2.md".to_string()]);
    assert_eq!(report.deleted, 0, "report-only: nothing deleted");
    assert!(
        report.confirmation.is_some(),
        "a non-empty missing set must mint a token"
    );
    assert_eq!(facts.rows_for(TAG), 3, "the stale row survives the report");
    assert_eq!(facts.deletes(), 0);

    // A fully present folder has nothing to confirm: no token is minted.
    dir.write("n2.md", "two\n");
    let healed = reconcile(&rec, dir.path(), None)
        .await
        .expect("healed pass");
    assert_eq!(healed.missing_on_disk, Vec::<String>::new());
    assert_eq!(
        healed.confirmation, None,
        "a token exists iff a note vanished (blueprint CONFIRMATION TOKEN)"
    );
}

#[tokio::test]
async fn test_a_changed_note_is_reinserted_with_one_upsert_and_no_deleted() {
    let dir = TempDir::new("changed");
    dir.write("note.md", "original body\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder.clone());

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    let before = embedder.calls();

    dir.write("note.md", "rewritten body\n");
    let report = reconcile(&rec, dir.path(), None).await.expect("edit pass");

    assert_eq!(report.upserted, 1, "the edit must be reindexed");
    assert_eq!(report.deleted, 0, "an edit is not a deletion");
    assert_eq!(
        embedder.calls() - before,
        1,
        "exactly one embed for the changed note"
    );
    assert_eq!(facts.rows_for(TAG), 1, "still one row, replaced");

    let rows = facts.rows.lock().expect("rows lock").clone();
    let stored = rows[0]
        .1
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("markdownContentHash"))
        .and_then(Value::as_str)
        .expect("stored hash");
    assert_eq!(
        stored,
        sha256_hex("rewritten body\n"),
        "the stored hash must be the new bytes"
    );
}

#[tokio::test]
async fn test_second_reconcile_embeds_nothing_and_upserts_nothing() {
    let dir = TempDir::new("idempotent");
    for index in 0..5 {
        dir.write(&format!("n{index}.md"), &format!("body {index}\n"));
    }
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder.clone());

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    let before = embedder.calls();

    let report = reconcile(&rec, dir.path(), None)
        .await
        .expect("second pass");
    assert_eq!(report.upserted, 0);
    assert_eq!(report.unchanged, 5);
    assert_eq!(embedder.calls(), before, "an unchanged pass embeds nothing");
}

#[tokio::test]
async fn test_unenumerable_subdirectory_yields_no_token() {
    let dir = TempDir::new("unenumerable");
    dir.write("sub/a.md", "a\n");
    dir.write("sub/b.md", "b\n");
    dir.write("sub/c.md", "c\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    assert_eq!(facts.rows_for(TAG), 3);

    let sub = dir.path().join("sub");
    std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o000))
        .expect("chmod sub");
    if std::fs::read_dir(&sub).is_ok() {
        // Running as root: permissions are advisory. Restore and skip.
        std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("restore sub");
        eprintln!("skipping: the test runs as root (chmod 000 does not deny)");
        return;
    }

    let report = reconcile(&rec, dir.path(), None)
        .await
        .expect("an unreadable subtree is a report, not an error");
    assert!(
        report.missing_on_disk.is_empty(),
        "an incomplete walk must never form a missing set, got {:?}",
        report.missing_on_disk
    );
    assert_eq!(
        report.confirmation, None,
        "no token without a complete walk"
    );
    assert!(
        report.errors.iter().any(|error| error.contains("sub")),
        "the failing directory must land in errors, got {:?}",
        report.errors
    );
    assert_eq!(facts.rows_for(TAG), 3, "rows intact");
    assert_eq!(report.deleted, 0);

    std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("restore sub");
}

#[cfg(unix)]
#[tokio::test]
async fn test_a_non_utf8_name_is_an_error_and_is_never_indexed() {
    use std::os::unix::ffi::OsStringExt;

    let dir = TempDir::new("non-utf8");
    dir.write("a.md", "a\n");
    dir.write("b.md", "b\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    let inserts_before = facts.inserts();

    let bad = std::ffi::OsString::from_vec(b"bad\x80.md".to_vec());
    std::fs::write(dir.path().join(bad), b"bad\n").expect("write non-utf8 note");

    let report = reconcile(&rec, dir.path(), None).await.expect("walk pass");
    assert_eq!(report.errors.len(), 1, "one non-UTF-8 name, one error");
    assert!(report.missing_on_disk.is_empty());
    assert_eq!(report.unchanged, 2, "the two valid notes are unchanged");
    assert_eq!(
        facts.inserts(),
        inserts_before,
        "the non-UTF-8 note must never be indexed"
    );
}

#[tokio::test]
async fn test_injected_read_failure_is_an_error_not_a_deletion() {
    let dir = TempDir::new("read-failure");
    dir.write("a.md", "a\n");
    dir.write("b.md", "b\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let base = reconciler(facts.clone(), embedder.clone());

    reconcile(&base, dir.path(), None)
        .await
        .expect("index pass");
    let before = embedder.calls();

    let failing = dir.path().join("b.md");
    let rec = base.with_note_reader(Arc::new(FailingReader {
        fail: failing.clone(),
    }));
    let report = reconcile(&rec, dir.path(), None)
        .await
        .expect("read-error pass");

    assert!(
        report.errors.iter().any(|error| error.contains("b.md")),
        "the unreadable note must be an error, got {:?}",
        report.errors
    );
    assert!(
        report.missing_on_disk.is_empty(),
        "a read failure is never a deletion"
    );
    assert_eq!(facts.rows_for(TAG), 2, "the unreadable note's row survives");
    assert_eq!(
        embedder.calls(),
        before,
        "the unreadable note is never embedded"
    );
}

#[tokio::test]
async fn test_a_private_row_is_counted_unchanged_not_reinserted() {
    let dir = TempDir::new("private-row");
    dir.write("visible.md", "visible\n");
    dir.write("hidden.md", "hidden\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    // The private row exists (memory_exists true) but the listing hides it.
    facts.seed(TAG, indexed_row("visible.md", "visible\n"));
    let hidden_id = derived_id("hidden.md");
    facts.hide(TAG, &hidden_id);

    let report = reconcile(&rec, dir.path(), None).await.expect("pass");

    assert_eq!(report.unchanged, 2, "both notes count as unchanged");
    assert_eq!(report.upserted, 0, "the hidden row must not be reinserted");
    assert!(report.errors.is_empty(), "got errors: {:?}", report.errors);
    assert_eq!(facts.inserts(), 0);
}

#[tokio::test]
async fn test_status_reads_without_writing() {
    let dir = TempDir::new("status");
    dir.write("n1.md", "one\n");
    dir.write("n2.md", "two\n");
    dir.write("n3.md", "three\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    // One stale row: a file that is no longer on disk.
    facts.seed(TAG, indexed_row("gone.md", "gone\n"));

    let status = rec.status(dir.path(), TAG).await.expect("status must read");
    assert_eq!(status.file_count, 3);
    assert_eq!(status.missing_count, 1);
    assert_eq!(facts.inserts(), 3);
    assert_eq!(facts.deletes(), 0, "status must not write");

    let sub = dir.path().join("gone-sub");
    std::fs::create_dir_all(&sub).expect("subdir");
    std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o000))
        .expect("chmod");
    if std::fs::read_dir(&sub).is_ok() {
        std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("restore");
        eprintln!("skipping the unreadable-subtree half: running as root");
        return;
    }
    let status = rec.status(dir.path(), TAG).await.expect("status");
    assert_eq!(
        status.missing_count, 0,
        "status must count no missing notes under an incomplete walk"
    );
    std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("restore");
}

#[tokio::test]
async fn test_a_concurrent_reconcile_is_refused_not_queued() {
    let dir = TempDir::new("busy");
    dir.write("n1.md", "one\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = Arc::new(reconciler(facts.clone(), embedder));
    let park = facts.park_next_list();

    let first_rec = rec.clone();
    let first_root = dir.path().to_path_buf();
    let first = tokio::spawn(async move { first_rec.reconcile(&first_root, TAG, None).await });

    park.entered.notified().await;
    let second = rec.reconcile(dir.path(), TAG, None).await;
    assert!(
        matches!(second, Err(MarkdownError::Busy)),
        "an overlapping reconcile must be refused, got {second:?}"
    );

    park.release.notify_one();
    let first = first.await.expect("first join");
    assert!(first.is_ok(), "the first call completes: {first:?}");
}

// ---------------------------------------------------------------------------
// Step 4 — token, apply, both rename paths
// ---------------------------------------------------------------------------

#[test]
fn test_token_material_is_injective() {
    use std::os::unix::ffi::OsStringExt;

    let root_a = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/bad\x80".to_vec()));
    let root_b = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/bad\x81".to_vec()));

    let set_one = ["a.md", "z.md\nb.md"];
    let set_two = ["a.md\nz.md", "b.md"];

    let token = ConfirmationToken::for_paths(&root_a, TAG, &set_one);
    let other_root = ConfirmationToken::for_paths(&root_b, TAG, &set_one);
    assert_ne!(token, other_root, "the root must bind the token");

    let other_set = ConfirmationToken::for_paths(&root_a, TAG, &set_two);
    assert_ne!(
        token, other_set,
        "two path sets that collide under join(\"\\n\") must not collide here"
    );

    let other_tag = ConfirmationToken::for_paths(&root_a, "another_tag", &set_one);
    assert_ne!(token, other_tag, "the container tag must bind the token");

    assert_eq!(token.wire(), format!("{}:{}", token.n, token.first8));
}

#[tokio::test]
async fn test_token_wiring_binds_the_report_to_for_paths() {
    let dir = TempDir::new("token-wiring");
    dir.write("n1.md", "one\n");
    dir.write("n2.md", "two\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts, embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    dir.remove("n2.md");
    let report = reconcile(&rec, dir.path(), None).await.expect("report");

    let expected_missing = ["n2.md"];
    assert_eq!(report.missing_on_disk, expected_missing);
    let expected = ConfirmationToken::for_paths(&dir.canonical(), TAG, &expected_missing);
    assert_eq!(
        report.confirmation.as_deref(),
        Some(expected.wire().as_str())
    );
}

#[tokio::test]
async fn test_token_binds_root_and_scope() {
    use std::os::unix::ffi::OsStringExt;

    let base = TempDir::new("token-roots");
    let root_a = base
        .path()
        .join(std::ffi::OsString::from_vec(b"bad\x80".to_vec()));
    let root_b = base
        .path()
        .join(std::ffi::OsString::from_vec(b"bad\x81".to_vec()));
    std::fs::create_dir_all(&root_a).expect("root a");
    std::fs::create_dir_all(&root_b).expect("root b");
    let root_a = std::fs::canonicalize(&root_a).expect("canonical a");
    let root_b = std::fs::canonicalize(&root_b).expect("canonical b");

    // A real tiny Store stand-in: one row for x.md, no file on disk in either
    // root, so both walks report it missing.
    let facts = Arc::new(FakeFacts::default());
    facts.seed(TAG, indexed_row("x.md", "x\n"));
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    let report_a = reconcile(&rec, &root_a, None).await.expect("report a");
    let token_a = report_a.confirmation.expect("a token for root a");
    let report_b = reconcile(&rec, &root_b, None).await.expect("report b");
    assert_ne!(
        token_a,
        report_b.confirmation.expect("a token for root b"),
        "the same path set under two roots must mint different tokens"
    );

    // Applying root a's token against root b is refused, zero writes.
    let refused = reconcile(&rec, &root_b, Some(&token_a)).await;
    assert!(
        matches!(refused, Err(MarkdownError::ConfirmationMismatch)),
        "a token minted for another root must be refused, got {refused:?}"
    );
    assert_eq!(facts.deletes(), 0);
}

#[tokio::test]
async fn test_deletion_requires_the_matching_confirmation_token() {
    let dir = TempDir::new("confirm");
    dir.write("n1.md", "one\n");
    dir.write("n2.md", "two\n");
    dir.write("n3.md", "three\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    assert_eq!(facts.rows_for(TAG), 3);

    // (i) a wrong token is refused, zero writes.
    dir.remove("n1.md");
    let refused = reconcile(&rec, dir.path(), Some("1:deadbeef")).await;
    assert!(matches!(refused, Err(MarkdownError::ConfirmationMismatch)));
    assert_eq!(facts.rows_for(TAG), 3, "a mismatch deletes nothing");

    // (ii) a token whose COUNT matches but whose SET does not is refused.
    let first = reconcile(&rec, dir.path(), None).await.expect("report n1");
    let stale_token = first.confirmation.clone().expect("token for n1");
    dir.write("n1.md", "one\n"); // restore n1
    dir.remove("n2.md"); // a different single missing note
    let refused = reconcile(&rec, dir.path(), Some(&stale_token)).await;
    assert!(
        matches!(refused, Err(MarkdownError::ConfirmationMismatch)),
        "same count, different set: the stale token must be refused"
    );
    assert_eq!(facts.rows_for(TAG), 3);

    // (iii) the current token deletes exactly the vanished note.
    let current = reconcile(&rec, dir.path(), None).await.expect("report n2");
    let token = current.confirmation.expect("token for n2");
    let applied = reconcile(&rec, dir.path(), Some(&token))
        .await
        .expect("apply");
    assert_eq!(applied.deleted, 1, "the vanished row is deleted");
    assert_eq!(applied.upserted, 0);
    assert_eq!(facts.rows_for(TAG), 2);
}

#[tokio::test]
async fn test_partial_checkout_reports_all_missing_and_deletes_nothing() {
    let dir = TempDir::new("partial");
    for index in 0..5 {
        dir.write(&format!("n{index}.md"), &format!("body {index}\n"));
    }
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");

    for index in 0..3 {
        dir.remove(&format!("n{index}.md"));
    }
    dir.write("extra.md", "extra\n");
    let partial = reconcile(&rec, dir.path(), None).await.expect("partial");
    assert_eq!(partial.missing_on_disk.len(), 3, "three vanished notes");
    assert_eq!(partial.deleted, 0, "report-only");
    let stale_token = partial.confirmation.expect("a token for the partial tree");

    for index in 0..3 {
        dir.write(&format!("n{index}.md"), &format!("body {index}\n"));
    }
    let restored = reconcile(&rec, dir.path(), None).await.expect("restored");
    assert!(restored.missing_on_disk.is_empty(), "nothing missing now");
    assert_eq!(restored.deleted, 0);
    assert_eq!(restored.upserted, 0, "restored notes are unchanged again");

    let refused = reconcile(&rec, dir.path(), Some(&stale_token)).await;
    assert!(
        matches!(refused, Err(MarkdownError::ConfirmationMismatch)),
        "a token from a half-checked-out tree must not delete after the restore"
    );
    assert_eq!(facts.deletes(), 0);
}

#[tokio::test]
async fn test_rename_with_a_frontmatter_id_keeps_one_row() {
    let dir = TempDir::new("rename-id");
    dir.write("notes/a.md", "---\nid: note-1\n---\nbody\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    assert_eq!(facts.rows_for(TAG), 1);

    std::fs::create_dir_all(dir.path().join("notes")).expect("notes dir");
    std::fs::rename(dir.path().join("notes/a.md"), dir.path().join("notes/b.md"))
        .expect("rename note");

    let report = reconcile(&rec, dir.path(), None)
        .await
        .expect("rename pass");
    assert!(
        report.missing_on_disk.is_empty(),
        "a rename with a stable id reports nothing missing, got {:?}",
        report.missing_on_disk
    );
    assert_eq!(report.upserted, 1);
    assert_eq!(facts.rows_for(TAG), 1, "still exactly one row");
    assert_eq!(report.deleted, 0);
}

#[tokio::test]
async fn test_rename_of_a_bare_note_is_reported_then_heals_on_confirmation() {
    let dir = TempDir::new("rename-bare");
    // Two byte-identical notes: a content-hash pairing would merge the wrong
    // pair, so the reconciler must never guess.
    dir.write("notes/a.md", "same body\n");
    dir.write("notes/c.md", "same body\n");
    let facts = Arc::new(FakeFacts::default());
    let embedder = Arc::new(CountingEmbedder::default());
    let rec = reconciler(facts.clone(), embedder);

    reconcile(&rec, dir.path(), None).await.expect("index pass");
    assert_eq!(facts.rows_for(TAG), 2);

    std::fs::rename(dir.path().join("notes/a.md"), dir.path().join("notes/b.md"))
        .expect("rename bare note");

    let report = reconcile(&rec, dir.path(), None)
        .await
        .expect("rename pass");
    assert_eq!(
        report.missing_on_disk,
        vec!["notes/a.md".to_string()],
        "the old path is reported, never silently adopted"
    );
    assert_eq!(report.deleted, 0);
    assert_eq!(facts.rows_for(TAG), 3, "N+1 rows, reported not leaked");

    let token = report.confirmation.expect("a token for the old path");
    let applied = reconcile(&rec, dir.path(), Some(&token))
        .await
        .expect("apply");
    assert_eq!(applied.deleted, 1);
    assert_eq!(facts.rows_for(TAG), 2, "healed back to N rows");
}

// ---------------------------------------------------------------------------
// Review rework — the walk and every note read run on the blocking pool
// ---------------------------------------------------------------------------

/// Counts ticker ticks strictly inside one helper's own window.
///
/// A helper samples the counter at its entry and at its exit, so the assertion
/// is a per-call delta and not an absolute count: ticks that land in some other
/// window cannot satisfy it. A helper running inline on a blocked
/// `current_thread` runtime observes 0 (the runtime is never polled); one
/// running in `spawn_blocking` observes several ticks of a 20 ms cadence while
/// it sleeps.
struct WindowProbe {
    ticks: Arc<AtomicUsize>,
    entry: AtomicUsize,
    exit: AtomicUsize,
}

impl WindowProbe {
    fn new(ticks: Arc<AtomicUsize>) -> Self {
        Self {
            ticks,
            entry: AtomicUsize::new(0),
            exit: AtomicUsize::new(0),
        }
    }

    fn enter(&self) {
        self.entry
            .store(self.ticks.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    fn leave(&self) {
        self.exit
            .store(self.ticks.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    fn delta(&self) -> usize {
        self.exit
            .load(Ordering::SeqCst)
            .saturating_sub(self.entry.load(Ordering::SeqCst))
    }
}

/// The walk seam's gated double: a 200 ms walk over the real tree.
struct GatedWalker {
    probe: Arc<WindowProbe>,
    delay: Duration,
}

impl DirWalker for GatedWalker {
    fn walk(&self, root: &Path) -> Walk {
        self.probe.enter();
        std::thread::sleep(self.delay);
        let walk = FsWalker.walk(root);
        self.probe.leave();
        walk
    }
}

/// The read seam's gated double: a 200 ms read that returns a fixed body.
struct GatedReader {
    probe: Arc<WindowProbe>,
    delay: Duration,
}

impl NoteReader for GatedReader {
    fn read(&self, _path: &Path) -> io::Result<Vec<u8>> {
        self.probe.enter();
        std::thread::sleep(self.delay);
        self.probe.leave();
        Ok(b"gated body\n".to_vec())
    }
}

#[test]
fn test_the_walk_and_note_reads_run_off_the_async_worker() {
    let dir = TempDir::new("off-worker");
    dir.write("slow.md", "slow body\n");

    let ticks = Arc::new(AtomicUsize::new(0));
    let walk_probe = Arc::new(WindowProbe::new(Arc::clone(&ticks)));
    let read_probe = Arc::new(WindowProbe::new(Arc::clone(&ticks)));
    let delay = Duration::from_millis(200);
    let rec = Reconciler::new(
        Arc::new(FakeFacts::default()),
        Arc::new(CountingEmbedder::default()),
    )
    .with_dir_walker(Arc::new(GatedWalker {
        probe: Arc::clone(&walk_probe),
        delay,
    }))
    .with_note_reader(Arc::new(GatedReader {
        probe: Arc::clone(&read_probe),
        delay,
    }));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build the current-thread runtime");
    runtime.block_on(async {
        let counter = Arc::clone(&ticks);
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                counter.fetch_add(1, Ordering::SeqCst);
            }
        });
        let report = reconcile(&rec, dir.path(), None).await.expect("one pass");
        ticker.abort();
        assert_eq!(report.upserted, 1, "the note is indexed");
        assert!(
            walk_probe.delta() > 0,
            "the walk blocked the async worker: no ticker tick landed inside its 200 ms \
             window, so the walk ran inline instead of in spawn_blocking"
        );
        assert!(
            read_probe.delta() > 0,
            "a note read blocked the async worker: no ticker tick landed inside its 200 ms \
             window, so the read ran inline instead of in spawn_blocking"
        );
    });
}

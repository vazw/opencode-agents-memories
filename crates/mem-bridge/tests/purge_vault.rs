//! W8b — the vault purge erasure leg (ADR-0012 D-13 … D-16).
//!
//! A real `VaultStore` over a real encrypted database, driven through the real
//! `purge_session` orchestrator: the round trip, the pre-lock refusals, the
//! derived default plus the additive override, the enumeration report, and
//! D-14's "rows only" survival.

mod common;

use std::sync::Mutex;

use common::{FixedScopeResolver, TestDir};
use mem_bridge::purge::{
    PurgeError, PurgeRequest, VaultLeg, purge_session, purge_session_observed,
};
use mem_episodic::store::EpisodicStore;
use mem_facts::store::FactsStore;
use mem_store::config::StoreConfig;
use mem_vault::scopes;
use mem_vault::{VaultEntry, VaultStore};

const PROJECT: &str = "project-a";
const SESSION: &str = "session-a";
const AGENT: &str = "agent-a";
/// The scope `FixedScopeResolver` derives for any project id.
const SCOPE: &str = "0123456789abcdef";
const OTHER_SCOPE: &str = "fedcba9876543210";
const REF: &str = "session:project-a:session-a:agent-a";
const OTHER_REF: &str = "session:project-a:session-b:agent-a";

fn resolver() -> FixedScopeResolver {
    FixedScopeResolver::default()
}

/// The vault config with encryption ON and NO caller key: the vault mints from
/// its own material. The shared bridge `common::store_config` sets encryption
/// off, which would make `put`/`erase` answer `EncryptionRequired` and red
/// these tests on correct code.
fn vault_config(dir: &TestDir) -> StoreConfig {
    let mut config = dir.store_config();
    config.database_encryption_enabled = true;
    config.database_encryption_key = None;
    config
}

fn vault_store(dir: &TestDir) -> VaultStore {
    VaultStore::new(vault_config(dir))
}

async fn episodic_store(dir: &TestDir) -> EpisodicStore {
    let store = EpisodicStore::new(dir.path().to_path_buf(), dir.store_config());
    store.ready().await.expect("episodic ready");
    store
}

fn request(vault_scopes: Vec<String>) -> PurgeRequest {
    PurgeRequest {
        project_id: PROJECT.to_string(),
        session_id: SESSION.to_string(),
        agent_id: AGENT.to_string(),
        vault_scopes,
    }
}

fn entry(content: &str, source_ref: &str) -> VaultEntry {
    VaultEntry {
        content: content.as_bytes().to_vec(),
        mime_type: None,
        source_ref: source_ref.to_string(),
        created_by: "test".to_string(),
    }
}

async fn put(store: &VaultStore, scope: &str, content: &str, source_ref: &str) -> String {
    store
        .put(scope, entry(content, source_ref))
        .await
        .expect("vault put")
}

// ---------------------------------------------------------------------------
// The round trip (D-13)
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_erases_the_session_ref() {
    let dir = TestDir::new("w8b-purge-roundtrip");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let a_one = put(&vault, SCOPE, "a1", REF).await;
    let a_two = put(&vault, SCOPE, "a2", REF).await;
    let b_one = put(&vault, SCOPE, "b1", OTHER_REF).await;
    let manual = put(&vault, SCOPE, "m1", "manual:opaque").await;

    let report = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect("the purge erases the session ref");

    assert_eq!(report.vault_leg, VaultLeg::Ran);
    assert_eq!(report.vault.addressed.len(), 1);
    let counts = &report.vault.addressed[0];
    assert_eq!(counts.scope, SCOPE);
    assert_eq!((counts.matched, counts.erased, counts.remaining), (2, 2, 0));
    assert!(report.vault.skipped_no_database.is_empty());
    assert!(vault.get(SCOPE, &a_one).await.expect("get").is_none());
    assert!(vault.get(SCOPE, &a_two).await.expect("get").is_none());
    assert!(
        vault.get(SCOPE, &b_one).await.expect("get").is_some(),
        "another session's rows survive"
    );
    assert!(
        vault.get(SCOPE, &manual).await.expect("get").is_some(),
        "manual content is not purgable"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_on_a_second_run_reports_zero_without_refusing() {
    let dir = TestDir::new("w8b-purge-rerun");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let hash = put(&vault, SCOPE, "once", REF).await;

    let first = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect("first purge");
    assert_eq!(first.vault.addressed[0].erased, 1);

    let second = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect("a second purge on zero rows is not a refusal");
    let counts = &second.vault.addressed[0];
    assert_eq!((counts.matched, counts.erased, counts.remaining), (0, 0, 0));
    assert!(vault.get(SCOPE, &hash).await.expect("get").is_none());
}

// ---------------------------------------------------------------------------
// D-14 — logical deletion only
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_leaves_the_ciphertext_key_and_marker_on_disk() {
    let dir = TestDir::new("w8b-purge-rows-only");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    put(&vault, SCOPE, "ciphertext content", REF).await;

    purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect("purge");

    assert!(
        vault.db_path(SCOPE).expect("db path").is_file(),
        "the database file survives (rows are deleted, not the file)"
    );
    assert!(
        vault.key_path(SCOPE).expect("key path").is_file(),
        "the key file survives (no key destruction until W8c)"
    );
    assert!(
        vault.marker_path(SCOPE).expect("marker path").is_file(),
        "the marker survives"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_leaves_a_manual_row_behind() {
    let dir = TestDir::new("w8b-purge-manual");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let session = put(&vault, SCOPE, "session row", REF).await;
    let manual = put(&vault, SCOPE, "manual row", "manual:opaque").await;

    purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect("purge");

    assert!(vault.get(SCOPE, &session).await.expect("get").is_none());
    assert!(
        vault.get(SCOPE, &manual).await.expect("get").is_some(),
        "a leg that deleted by scope would lose this row too"
    );
}

// ---------------------------------------------------------------------------
// D-15 — the derived default, the override, the enumeration
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_derives_the_scope_and_reports_a_present_scope_it_did_not_address() {
    let dir = TestDir::new("w8b-purge-enumerate");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let derived = put(&vault, SCOPE, "derived row", REF).await;
    let other = put(&vault, OTHER_SCOPE, "other row", REF).await;

    let report = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect("purge");

    assert_eq!(report.vault.addressed.len(), 1, "only the derived scope");
    assert_eq!(report.vault.addressed[0].scope, SCOPE);
    assert!(vault.get(SCOPE, &derived).await.expect("get").is_none());
    assert_eq!(report.vault.enumerated, vec![SCOPE, OTHER_SCOPE]);
    assert_eq!(
        report.vault.unaddressed.len(),
        1,
        "the other present scope is reported, not erased"
    );
    assert!(
        scopes::is_valid_scope(&report.vault.unaddressed[0]),
        "reported as a 16-hex scope hash, not a path"
    );
    assert!(
        vault.get(OTHER_SCOPE, &other).await.expect("get").is_some(),
        "an unaddressed scope is never opened or erased"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_erases_a_named_override_scope_in_addition_to_the_derived_one() {
    let dir = TestDir::new("w8b-purge-override-add");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let derived = put(&vault, SCOPE, "derived row", REF).await;
    let other = put(&vault, OTHER_SCOPE, "other row", REF).await;

    let report = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![OTHER_SCOPE.to_string()]),
        None,
    )
    .await
    .expect("purge");

    assert_eq!(report.vault.addressed.len(), 2, "derived plus the override");
    assert!(
        report.vault.skipped_no_database.is_empty(),
        "both addressed scopes exist"
    );
    assert!(vault.get(SCOPE, &derived).await.expect("get").is_none());
    assert!(
        vault.get(OTHER_SCOPE, &other).await.expect("get").is_none(),
        "the override ADDs a scope; a replace would leave these rows"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_refuses_an_invalid_override_before_any_lock() {
    let dir = TestDir::new("w8b-purge-invalid-override");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    put(&vault, SCOPE, "derived row", REF).await;

    let error = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec!["not-a-hash".to_string()]),
        None,
    )
    .await
    .expect_err("an invalid override is a refusal");

    assert!(matches!(error, PurgeError::InvalidVaultScope), "{error:?}");
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_refuses_an_override_that_does_not_resolve() {
    let dir = TestDir::new("w8b-purge-override-absent");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let derived = put(&vault, SCOPE, "derived row", REF).await;

    let error = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![OTHER_SCOPE.to_string()]),
        None,
    )
    .await
    .expect_err("an override with no database is a refusal");

    assert!(matches!(error, PurgeError::Failed(_)), "{error:?}");
    assert!(
        vault.get(SCOPE, &derived).await.expect("get").is_some(),
        "the refusal happens before any delete, so the derived rows survive"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_refuses_an_override_with_no_key_material() {
    let dir = TestDir::new("w8b-purge-override-nokey");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    let derived = put(&vault, SCOPE, "derived row", REF).await;
    // The override scope really exists on disk (db + marker) … and then its
    // key file is removed: a key-holder loss, which the purge must refuse
    // before deleting anything.
    put(&vault, OTHER_SCOPE, "other row", REF).await;
    let key_path = vault.key_path(OTHER_SCOPE).expect("key path");
    assert!(
        key_path.is_file(),
        "the fixture really has key material first"
    );
    std::fs::remove_file(&key_path).expect("remove the override's key");

    let error = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![OTHER_SCOPE.to_string()]),
        None,
    )
    .await
    .expect_err("an override with no key file is a refusal");

    assert!(matches!(error, PurgeError::Failed(_)), "{error:?}");
    assert!(error.to_string().contains("no key material"), "{error}");
    assert!(
        vault.get(SCOPE, &derived).await.expect("get").is_some(),
        "the derived rows survive a pre-lock refusal"
    );
}

// ---------------------------------------------------------------------------
// Same-root and no-store refusals (D-13)
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_refuses_a_vault_store_rooted_elsewhere() {
    let episodic_dir = TestDir::new("w8b-purge-root-episodic");
    let vault_dir = TestDir::new("w8b-purge-root-vault");
    let store = episodic_store(&episodic_dir).await;
    let vault = vault_store(&vault_dir);
    put(&vault, SCOPE, "row in the other root", REF).await;

    let error = purge_session(
        &store,
        None,
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
    )
    .await
    .expect_err("a vault store rooted elsewhere is refused");

    assert!(matches!(error, PurgeError::Failed(_)), "{error:?}");
    assert!(
        error.to_string().contains("the same storage root"),
        "{error}"
    );
    assert_eq!(
        scopes::enumerate_scopes(vault_dir.path())
            .expect("enumerate")
            .len(),
        1,
        "a refused purge erases nothing"
    );
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_purge_refuses_a_present_scope_when_no_store_is_supplied() {
    let dir = TestDir::new("w8b-purge-no-store");
    let store = episodic_store(&dir).await;
    let vault = vault_store(&dir);
    put(&vault, SCOPE, "row", REF).await;

    let error = purge_session(&store, None, None, &resolver(), &request(vec![]), None)
        .await
        .expect_err("a present scope with no store is refused");

    assert!(matches!(error, PurgeError::Failed(_)), "{error:?}");
    assert!(
        error.to_string().contains(SCOPE),
        "the refusal names the scope as a 16-hex value: {error}"
    );
}

// ---------------------------------------------------------------------------
// Leg order
// ---------------------------------------------------------------------------

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn test_vault_leg_runs_after_the_episodic_leg() {
    let dir = TestDir::new("w8b-purge-leg-order");
    let store = episodic_store(&dir).await;
    let facts = FactsStore::new(dir.store_config());
    facts.ready().await.expect("facts ready");
    let vault = vault_store(&dir);
    put(&vault, SCOPE, "row", REF).await;
    let events: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

    purge_session_observed(
        &store,
        Some(&facts),
        Some(&vault),
        &resolver(),
        &request(vec![]),
        None,
        &|leg| events.lock().expect("events").push(leg),
    )
    .await
    .expect("purge");

    assert_eq!(
        events.lock().expect("events").clone(),
        vec!["facts", "episodic", "vault"],
        "the vault leg runs last"
    );
}

//! W8a — `vault_source_ref` helper contract (AC-8). W8b adds the exhaustive
//! erasure catalog (`purge_source_ref`, ADR-0012 D-16).

use mem_bridge::vault_source_ref::{VaultSourceKind, purge_source_ref, vault_source_ref};

#[test]
fn test_vault_source_ref_format_and_determinism() {
    let id = "proj:session:agent";
    let first = vault_source_ref(VaultSourceKind::Session, id);
    let second = vault_source_ref(VaultSourceKind::Session, id);
    assert_eq!(first, format!("session:{id}"));
    assert_eq!(first, second, "deterministic across calls");
    // other kinds map to their tagged prefix
    assert_eq!(
        vault_source_ref(VaultSourceKind::Milestone, "m1"),
        "milestone:m1"
    );
    assert_eq!(vault_source_ref(VaultSourceKind::Fact, "f1"), "fact:f1");
    assert_eq!(vault_source_ref(VaultSourceKind::Manual, "x"), "manual:x");
}

/// D-16: exactly one kind is erasable, and the catalog builds the same string
/// the feeder writes.
#[test]
fn test_purge_source_ref_erases_only_the_session_kind() {
    let id = "p:s:a";
    assert_eq!(
        purge_source_ref(VaultSourceKind::Session, id),
        Some(vault_source_ref(VaultSourceKind::Session, id)),
        "the erasure predicate is the producer's own string"
    );
    assert_eq!(
        purge_source_ref(VaultSourceKind::Session, id),
        Some("session:p:s:a".to_string())
    );
    assert_eq!(purge_source_ref(VaultSourceKind::Milestone, "m1"), None);
    assert_eq!(purge_source_ref(VaultSourceKind::Fact, "f1"), None);
    assert_eq!(
        purge_source_ref(VaultSourceKind::Manual, "x"),
        None,
        "manual content is declared through not_erased, never erased"
    );
}

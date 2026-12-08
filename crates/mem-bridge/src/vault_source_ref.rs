//! Single construction site for vault `source_ref` strings (W8a).
//!
//! `mem-vault` stores `source_ref` opaquely and validates shape only; the
//! tagged grammar lives here so the purge erasure leg (W8b) can match what
//! the feeder wrote. `vault_source_ref` is the ONLY place that builds these
//! strings — a second construction site would let the erasure leg silently
//! no-op.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultSourceKind {
    Milestone,
    Session,
    Fact,
    Manual,
}

impl VaultSourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Milestone => "milestone",
            Self::Session => "session",
            Self::Fact => "fact",
            Self::Manual => "manual",
        }
    }
}

pub fn vault_source_ref(kind: VaultSourceKind, id: &str) -> String {
    format!("{}:{}", kind.as_str(), id)
}

/// The erasure catalog (ADR-0012 D-16): which ref kinds a purge may erase.
///
/// One arm per [`VaultSourceKind`], no wildcard: adding a kind is a compile
/// error here, not a silent "not erasable". Only `Session` returns `Some`, and
/// it delegates to [`vault_source_ref`] so the predicate is byte-identical to
/// what the feeder wrote. `Milestone` and `Fact` have no producer (no eraser is
/// designed); `Manual` is not purgable and is declared through `not_erased`.
///
/// This is the ONLY predicate builder the erase leg may call; calling
/// `vault_source_ref` directly would leave this match dead in the erase path.
pub fn purge_source_ref(kind: VaultSourceKind, id: &str) -> Option<String> {
    match kind {
        VaultSourceKind::Session => Some(vault_source_ref(VaultSourceKind::Session, id)),
        VaultSourceKind::Milestone => None,
        VaultSourceKind::Fact => None,
        VaultSourceKind::Manual => None,
    }
}

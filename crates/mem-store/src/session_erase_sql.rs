//! NET-NEW — no upstream oracle; not part of the golden SQL locus in
//! `sql.rs`. Session-scoped erase of the tier-1 `memories` shard (issue 188).
//!
//! The DELETE and COUNT statements MUST carry the identical predicate, so the
//! DELETE and the post-delete re-count share one `MULTI-INDEX OR` plan over
//! `idx_session_id` (measured at `7fade1c`; see
//! `docs/evidence/capture-summary-erase-20261210/MEASUREMENT.md`). The
//! metadata arm is required for consolidation-derived rows, which carry no
//! column value; the pattern is the exact `%"sessionID":"<id>"%` JSON form, so
//! a markdown path that merely contains the id does not match.

/// Deletes every row linked to a session — the column arm for current rows,
/// the metadata arm for rows whose `session_id` is NULL.
pub const DELETE_MEMORIES_BY_SESSION: &str =
    "DELETE FROM memories WHERE session_id = ? OR (session_id IS NULL AND metadata LIKE ?)";

/// Counts what the identical predicate still matches (the post-delete
/// re-count; a non-zero value fails the erase leg).
pub const COUNT_MEMORIES_BY_SESSION: &str = "SELECT COUNT(*) AS count FROM memories WHERE session_id = ? OR (session_id IS NULL AND metadata LIKE ?)";

/// The `metadata LIKE` pattern for a session: exactly `%"sessionID":"<id>"%`.
///
/// Both `%` are wildcards by construction and the id is bound as a value, so
/// quotes or `%` inside the id cannot escape the literal. A bare
/// `%<id>%` would also match `notes/<id>.md`; this form cannot.
pub fn metadata_session_like(session_id: &str) -> String {
    format!("%\"sessionID\":\"{session_id}\"%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_session_like_is_the_exact_json_form() {
        let pattern = metadata_session_like("sess-1");
        assert_eq!(pattern, r#"%"sessionID":"sess-1"%"#);

        // A LIKE with only its outer wildcards matches iff the inner literal
        // occurs in the text — that is the whole predicate's metadata arm.
        let literal = &pattern[1..pattern.len() - 1];
        assert_eq!(literal, r#""sessionID":"sess-1""#);

        let capture_metadata = r#"{"source":"auto-capture","sessionID":"sess-1"}"#;
        assert!(
            capture_metadata.contains(literal),
            "the exact form matches a capture row's metadata"
        );

        // Distinguishing input: the naive `%sess-1%` mutant matches this
        // markdown path; the exact form does not (AC 3).
        let folder_metadata = r#"{"markdownRelPath":"notes/sess-1.md","markdownContentHash":"c","source":"markdown"}"#;
        assert!(
            folder_metadata.contains("sess-1"),
            "the path really carries the id"
        );
        assert!(
            !folder_metadata.contains(literal),
            "the exact form must not match a markdown path that contains the id"
        );

        assert_ne!(pattern, "sess-1", "a bare id is not the pattern");
    }
}

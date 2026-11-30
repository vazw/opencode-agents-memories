//! `validation` — port of upstream
//! `src/services/ai/validators/user-profile-validator.ts` plus the PRD's
//! net-new trait-content bounds (R8).
//!
//! [`UserProfileValidator::validate`] reproduces every upstream error sentence
//! byte-for-byte. R8 adds a trait *type* enum ([`TraitType`]) and a 3–500
//! **character** content bound, both enforced inside `validate` — so a provider
//! payload that violates them is rejected before any merge.
//!
//! [`validate_analysis_value`] is **not** a port: it is a deliberate divergence
//! (issue 179). Upstream rejects the whole response on one bad item; that
//! discards five valid siblings and re-selects the same prompts forever. Here a
//! per-item rule pass drops only the offending item into [`ValidatedAnalysis::dropped`]
//! and keeps the rest. The payload's *shape* faults (non-object, array, empty
//! object, a null top-level member, a section that is not an array) still fail
//! the whole value as a [`ProfileError::Payload`] — there is no item to keep in
//! those cases, and that is the one fault the round's native→external fallback
//! exists for.
//!
//! Both functions are **total**: untrusted model output can never panic them.

use serde::Serialize;
use serde_json::Value;

use crate::error::ProfileError;
use crate::profile_store::{ProfileData, ProfileItem, ProfileUpdates};

/// Upstream `USER_PROFILE_LLM_CONFIDENCE_MAX` — the maximum the analysis tool
/// schema advertises and the validator enforces.
pub const USER_PROFILE_LLM_CONFIDENCE_MAX: f64 = 1.0;

/// PRD §Phase 3 W3.3: "Validation: trait type enum + content length bounds
/// (3–500 chars)" — inclusive lower bound.
pub const TRAIT_MIN_CHARS: usize = 3;

/// PRD §Phase 3 W3.3 — inclusive upper bound.
pub const TRAIT_MAX_CHARS: usize = 500;

/// The three profile sections a trait id can belong to (R8's type enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraitType {
    Preference,
    Pattern,
    Workflow,
}

impl TraitType {
    /// Upstream `itemTypeFromId`: the synthetic id's prefix selects the section.
    pub fn from_id_prefix(id: &str) -> Option<TraitType> {
        if id.starts_with("pref_") {
            Some(TraitType::Preference)
        } else if id.starts_with("pat_") {
            Some(TraitType::Pattern)
        } else if id.starts_with("wf_") {
            Some(TraitType::Workflow)
        } else {
            None
        }
    }

    /// The upstream section name for this type.
    pub fn section(self) -> &'static str {
        match self {
            TraitType::Preference => "preferences",
            TraitType::Pattern => "patterns",
            TraitType::Workflow => "workflows",
        }
    }
}

/// The one place the bounds sentence is templated, so the helper's
/// `preferences.description …` shape and the validator's index-prefixed
/// `preferences[0].description …` shape can never drift apart.
fn content_bounds_sentence(prefix: &str) -> String {
    format!(
        "{prefix}.description must be between {TRAIT_MIN_CHARS} and {TRAIT_MAX_CHARS} characters"
    )
}

/// PRD's content bound for one trait kind (R8).
///
/// Counts **characters** (`chars().count()`), so a 3-character CJK description
/// is valid and no slice can split a UTF-8 sequence. Both bounds are inclusive.
pub fn validate_trait_content(kind: TraitType, description: &str) -> Result<(), String> {
    let length = description.chars().count();
    if !(TRAIT_MIN_CHARS..=TRAIT_MAX_CHARS).contains(&length) {
        return Err(content_bounds_sentence(kind.section()));
    }
    Ok(())
}

/// Char-safe clamp of one description to the validator's own bound. Idempotent:
/// `clamp(clamp(x)) == clamp(x)`. Never lengthens, never splits a UTF-8
/// sequence, and cannot produce a string shorter than `TRAIT_MIN_CHARS`.
pub fn clamp_trait_description(description: &str) -> String {
    if description.chars().count() <= TRAIT_MAX_CHARS {
        description.to_string()
    } else {
        description.chars().take(TRAIT_MAX_CHARS).collect()
    }
}

/// The stored-profile sanitiser: the **ceiling** half of the validator's bound.
///
/// Every prompt-rendered string is clamped to `TRAIT_MAX_CHARS` — the three
/// category `description`s, each workflow `steps[]` entry, each `evidence[]`
/// entry, and each learning path's `topic`/`description`. Nothing is deleted
/// and there is no floor: a short item is persisted and rendered verbatim
/// (issue 179 — the writer is not the place to judge content). Every other
/// field is untouched, including `extra` maps and `centroid`/`anchor`.
/// Idempotent over `ProfileData`.
pub fn sanitize_profile_data(data: &ProfileData) -> ProfileData {
    fn clamp_items(items: &[ProfileItem]) -> Vec<ProfileItem> {
        items
            .iter()
            .map(|item| {
                let mut item = item.clone();
                item.description = clamp_trait_description(&item.description);
                if let Some(steps) = item.steps.as_mut() {
                    for step in steps {
                        *step = clamp_trait_description(step);
                    }
                }
                if let Some(evidence) = item.evidence.as_mut() {
                    for entry in evidence {
                        *entry = clamp_trait_description(entry);
                    }
                }
                item
            })
            .collect()
    }

    ProfileData {
        preferences: clamp_items(&data.preferences),
        patterns: clamp_items(&data.patterns),
        workflows: clamp_items(&data.workflows),
        learning_paths: data.learning_paths.as_ref().map(|paths| {
            paths
                .iter()
                .map(|path| {
                    let Some(fields) = path.as_object() else {
                        return path.clone();
                    };
                    let mut fields = fields.clone();
                    for key in ["topic", "description"] {
                        if let Some(Value::String(text)) = fields.get(key) {
                            fields.insert(
                                key.to_owned(),
                                Value::String(clamp_trait_description(text)),
                            );
                        }
                    }
                    Value::Object(fields)
                })
                .collect()
        }),
    }
}

/// Upstream `ValidationResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationResult {
    pub valid: bool,
    pub errors: Vec<String>,
    /// `Some` only when `valid`.
    pub data: Option<ProfileData>,
}

/// Upstream `UserProfileValidator`.
pub struct UserProfileValidator;

impl UserProfileValidator {
    /// Upstream `UserProfileValidator.validate`, plus the R8 description bound.
    ///
    /// Never panics and never mutates its input.
    pub fn validate(value: &Value) -> ValidationResult {
        let Some(object) = value.as_object() else {
            let sentence = if value.is_array() {
                "Response cannot be an array"
            } else {
                "Response is not an object"
            };
            return invalid(vec![sentence.to_string()]);
        };
        if object.is_empty() {
            return invalid(vec!["Response object is empty".to_string()]);
        }

        let mut errors: Vec<String> = Vec::new();
        for (key, member) in object {
            if member.is_null() {
                errors.push(format!("Field '{key}' is null or undefined"));
            }
        }
        if !errors.is_empty() {
            return invalid(errors);
        }

        if let Some(preferences) = object.get("preferences") {
            errors.extend(validate_preferences(preferences));
        }
        if let Some(patterns) = object.get("patterns") {
            errors.extend(validate_patterns(patterns));
        }
        if let Some(workflows) = object.get("workflows") {
            errors.extend(validate_workflows(workflows));
        }
        if !errors.is_empty() {
            return invalid(errors);
        }

        // DIVERGENCE (disclosed): upstream hands the raw object back as
        // `UserProfileData` (TypeScript is structural, and it trusts the checks
        // above). Rust needs a real `ProfileData`, so a payload that passes
        // every check but carries an unmodelled field of the wrong type (e.g.
        // `"frequency": "two"`) is *rejected* rather than partially parsed —
        // refusing is the data-loss-safe answer (R7/R11).
        match serde_json::from_value::<ProfileData>(value.clone()) {
            Ok(data) => ValidationResult {
                valid: true,
                errors: Vec::new(),
                data: Some(data),
            },
            Err(error) => invalid(vec![format!(
                "Response is not a parseable profile payload: {error}"
            )]),
        }
    }
}

fn invalid(errors: Vec<String>) -> ValidationResult {
    ValidationResult {
        valid: false,
        errors,
        data: None,
    }
}

/// Upstream `validatePreferences` + the R8 description bound.
fn validate_preferences(value: &Value) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return vec!["preferences must be an array".to_string()];
    };
    let mut errors = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(fields) = item.as_object() else {
            errors.push(format!("preferences[{index}] is not an object"));
            continue;
        };
        if !is_non_empty_string(fields.get("category")) {
            errors.push(format!(
                "preferences[{index}].category is missing or invalid"
            ));
        }
        check_description(fields, "preferences", index, &mut errors);
        let confidence_valid = fields
            .get("confidence")
            .and_then(Value::as_f64)
            .is_some_and(|confidence| {
                (0.0..=USER_PROFILE_LLM_CONFIDENCE_MAX).contains(&confidence)
            });
        if !confidence_valid {
            errors.push(format!(
                "preferences[{index}].confidence must be a finite number between 0 and 1"
            ));
        }
        match fields.get("evidence") {
            Some(Value::Array(entries)) if entries.is_empty() => {
                errors.push(format!("preferences[{index}].evidence cannot be empty"));
            }
            Some(Value::Array(_)) => {}
            _ => errors.push(format!("preferences[{index}].evidence must be an array")),
        }
    }
    errors
}

/// Upstream `validatePatterns` + the R8 description bound.
fn validate_patterns(value: &Value) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return vec!["patterns must be an array".to_string()];
    };
    let mut errors = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(fields) = item.as_object() else {
            errors.push(format!("patterns[{index}] is not an object"));
            continue;
        };
        if !is_non_empty_string(fields.get("category")) {
            errors.push(format!("patterns[{index}].category is missing or invalid"));
        }
        check_description(fields, "patterns", index, &mut errors);
    }
    errors
}

/// Upstream `validateWorkflows` + the R8 description bound.
fn validate_workflows(value: &Value) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return vec!["workflows must be an array".to_string()];
    };
    let mut errors = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(fields) = item.as_object() else {
            errors.push(format!("workflows[{index}] is not an object"));
            continue;
        };
        check_description(fields, "workflows", index, &mut errors);
        match fields.get("steps") {
            Some(Value::Array(entries)) if entries.is_empty() => {
                errors.push(format!("workflows[{index}].steps cannot be empty"));
            }
            Some(Value::Array(_)) => {}
            _ => errors.push(format!("workflows[{index}].steps must be an array")),
        }
    }
    errors
}

/// One item's description: presence/type (upstream) then the R8 bounds.
fn check_description(
    fields: &serde_json::Map<String, Value>,
    section: &str,
    index: usize,
    errors: &mut Vec<String>,
) {
    match fields.get("description").and_then(Value::as_str) {
        Some(description) if !description.is_empty() => {
            if validate_trait_content(trait_type_for(section), description).is_err() {
                errors.push(content_bounds_sentence(&format!("{section}[{index}]")));
            }
        }
        _ => errors.push(format!(
            "{section}[{index}].description is missing or invalid"
        )),
    }
}

/// The section's [`TraitType`] (the validator reaches here per section).
fn trait_type_for(section: &str) -> TraitType {
    match section {
        "patterns" => TraitType::Pattern,
        "workflows" => TraitType::Workflow,
        _ => TraitType::Preference,
    }
}

/// Upstream's `!value || typeof value !== "string"` (an empty string is falsy).
fn is_non_empty_string(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

/// One model-authored item the salve refused, as a stable `(field, rule)` pair.
///
/// `field` is the dotted path with **no** item index (`preferences.description`,
/// `workflows.steps[]`); `rule` names the check that failed. The type is
/// serialized into an engine event, so it is content-free by construction: it
/// can never carry a description, category, evidence string or raw index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DroppedItem {
    pub field: &'static str,
    pub rule: &'static str,
}

/// What one analysis payload yields: the accepted updates plus what the
/// per-item salve refused.
///
/// The round consumes both halves at once, which is why this is a struct and
/// not a new [`ProfileError`] variant: an error arm cannot carry the accepted
/// updates, so every caller would have to treat a "successful error" specially.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedAnalysis {
    pub updates: ProfileUpdates,
    /// Empty when every item passed.
    pub dropped: Vec<DroppedItem>,
}

/// Validates one provider payload and hands back the accepted updates plus the
/// items the salve refused.
///
/// Deliberate divergence from upstream (issue 179): one out-of-bounds item
/// drops that item only, never the batch. A **shape** fault — non-object,
/// array, empty object, a null top-level member, a section that is not an array
/// — is still [`ProfileError::Payload`], and is the only fault that keeps the
/// round's native→external fallback: there is no item to keep and no single
/// field to drop, so the reply as a whole is unusable.
///
/// Sections are always `Some(… )` (an absent section is `Some(vec![])`), so a
/// dropped item is represented only in [`ValidatedAnalysis::dropped`] and never
/// as `None`.
pub fn validate_analysis_value(value: &Value) -> Result<ValidatedAnalysis, ProfileError> {
    let Some(object) = value.as_object() else {
        let sentence = if value.is_array() {
            "Response cannot be an array"
        } else {
            "Response is not an object"
        };
        return Err(ProfileError::Payload(sentence.to_string()));
    };
    if object.is_empty() {
        return Err(ProfileError::Payload(
            "Response object is empty".to_string(),
        ));
    }
    let nulls: Vec<String> = object
        .iter()
        .filter(|(_, member)| member.is_null())
        .map(|(key, _)| format!("Field '{key}' is null or undefined"))
        .collect();
    if !nulls.is_empty() {
        return Err(ProfileError::Payload(nulls.join("; ")));
    }

    let mut dropped = Vec::new();
    let preferences = salvage_section(object.get("preferences"), "preferences", &mut dropped)?;
    let patterns = salvage_section(object.get("patterns"), "patterns", &mut dropped)?;
    let workflows = salvage_section(object.get("workflows"), "workflows", &mut dropped)?;
    Ok(ValidatedAnalysis {
        updates: ProfileUpdates {
            preferences: Some(preferences),
            patterns: Some(patterns),
            workflows: Some(workflows),
        },
        dropped,
    })
}

/// One section's per-item pass: structure is the caller's, shape is this
/// function's.
///
/// A section that is present but not an array is a shape fault (the whole
/// reply); an element that is not an object, breaks a rule, or will not
/// deserialize is one dropped item.
fn salvage_section(
    raw: Option<&Value>,
    section: &'static str,
    dropped: &mut Vec<DroppedItem>,
) -> Result<Vec<ProfileItem>, ProfileError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(ProfileError::Payload(format!("{section} must be an array")));
    };
    let mut kept = Vec::new();
    for item in items {
        let Some(fields) = item.as_object() else {
            dropped.push(DroppedItem {
                field: section,
                rule: "not_object",
            });
            continue;
        };
        if let Some(broken) = first_broken_rule(section, fields) {
            dropped.push(broken);
            continue;
        }
        // The rules cover every bound the validator knows; a remaining
        // deserialization fault (an unmodelled field of the wrong type) is
        // still an item-level fault, so it drops that item alone.
        match serde_json::from_value::<ProfileItem>(item.clone()) {
            Ok(kept_item) => kept.push(kept_item),
            Err(_) => dropped.push(DroppedItem {
                field: section,
                rule: "not_parseable",
            }),
        }
    }
    Ok(kept)
}

/// The first rule `fields` breaks, in the rule table's order.
fn first_broken_rule(
    section: &'static str,
    fields: &serde_json::Map<String, Value>,
) -> Option<DroppedItem> {
    match section {
        "workflows" => {
            if let Some(broken) = description_rule(fields, "workflows") {
                return Some(broken);
            }
            match fields.get("steps") {
                Some(Value::Array(entries)) => {
                    if entries.is_empty() {
                        return Some(DroppedItem {
                            field: "workflows.steps",
                            rule: "empty",
                        });
                    }
                    if entries.iter().any(is_over_bound) {
                        return Some(DroppedItem {
                            field: "workflows.steps[]",
                            rule: "too_long",
                        });
                    }
                }
                _ => {
                    return Some(DroppedItem {
                        field: "workflows.steps",
                        rule: "not_array",
                    });
                }
            }
            None
        }
        "patterns" => {
            if !is_non_empty_string(fields.get("category")) {
                return Some(DroppedItem {
                    field: "patterns.category",
                    rule: "missing",
                });
            }
            description_rule(fields, "patterns")
        }
        _ => {
            if !is_non_empty_string(fields.get("category")) {
                return Some(DroppedItem {
                    field: "preferences.category",
                    rule: "missing",
                });
            }
            if let Some(broken) = description_rule(fields, "preferences") {
                return Some(broken);
            }
            let confidence_valid = fields
                .get("confidence")
                .and_then(Value::as_f64)
                .is_some_and(|confidence| {
                    (0.0..=USER_PROFILE_LLM_CONFIDENCE_MAX).contains(&confidence)
                });
            if !confidence_valid {
                return Some(DroppedItem {
                    field: "preferences.confidence",
                    rule: "out_of_range",
                });
            }
            match fields.get("evidence") {
                Some(Value::Array(entries)) => {
                    if entries.is_empty() {
                        return Some(DroppedItem {
                            field: "preferences.evidence",
                            rule: "empty",
                        });
                    }
                    if entries.iter().any(is_over_bound) {
                        return Some(DroppedItem {
                            field: "preferences.evidence[]",
                            rule: "too_long",
                        });
                    }
                }
                _ => {
                    return Some(DroppedItem {
                        field: "preferences.evidence",
                        rule: "not_array",
                    });
                }
            }
            None
        }
    }
}

/// One item's description presence (upstream's falsy = missing) then the R8
/// bounds.
fn description_rule(
    fields: &serde_json::Map<String, Value>,
    section: &'static str,
) -> Option<DroppedItem> {
    let field = match section {
        "patterns" => "patterns.description",
        "workflows" => "workflows.description",
        _ => "preferences.description",
    };
    match fields.get("description").and_then(Value::as_str) {
        Some(description) if !description.is_empty() => {
            let length = description.chars().count();
            if length < TRAIT_MIN_CHARS {
                Some(DroppedItem {
                    field,
                    rule: "too_short",
                })
            } else if length > TRAIT_MAX_CHARS {
                Some(DroppedItem {
                    field,
                    rule: "too_long",
                })
            } else {
                None
            }
        }
        _ => Some(DroppedItem {
            field,
            rule: "missing",
        }),
    }
}

/// A `steps[]` / `evidence[]` element over the ceiling (non-strings are left to
/// the deserialization pass).
fn is_over_bound(entry: &Value) -> bool {
    entry
        .as_str()
        .is_some_and(|text| text.chars().count() > TRAIT_MAX_CHARS)
}

/// Upstream `shouldRunAutomaticProfileCleanup` L15-27.
///
/// `interval` is an `f64` on purpose: upstream's `Number.isInteger(interval)`
/// guard rejects a fractional configured interval, and
/// `ProfileConfig::auto_cleanup_interval` is a float.
pub fn should_run_automatic_profile_cleanup(
    previous_prompt_count: i64,
    added_prompt_count: i64,
    interval: f64,
    enabled: bool,
) -> bool {
    if !enabled || !interval.is_finite() || interval.fract() != 0.0 || interval <= 0.0 {
        return false;
    }
    ((previous_prompt_count as f64) / interval).floor()
        < (((previous_prompt_count + added_prompt_count) as f64) / interval).floor()
}

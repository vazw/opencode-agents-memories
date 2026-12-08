//! The `memoryBackend` / `markdownPath` config keys (blueprint
//! 20261208-1103-markdown-vault-r5, Step 1).
//!
//! `FileConfig` is deliberately NOT `deny_unknown_fields` (upstream forward
//! compatibility), so before this module these two keys were silently
//! tolerated: a user who set `memoryBackend: "markdown"` got a clean load and a
//! folder nothing ever read. Every assertion below fails on that defect.

mod common;

use std::collections::BTreeMap;

use mem_core::config::{Config, ConfigPaths, MemoryBackend};
use mem_core::error::ConfigError;

type Env = BTreeMap<String, String>;

/// Loads a config from a lone global candidate file written under a fresh home.
fn load(content: &str) -> Result<Config, ConfigError> {
    let home = common::unique_temp_dir("markdown-home");
    common::write_file(&home, ".config/opencode/opencode-mem.jsonc", content);
    let paths = ConfigPaths::standard(&home);
    Config::load(&paths, &Env::new())
}

#[test]
fn test_memory_backend_absent_is_database_and_no_path() {
    let config = load("{}").expect("an empty config must load");
    assert_eq!(config.memory_backend, MemoryBackend::Database);
    assert_eq!(config.markdown_path, None);
}

#[test]
fn test_markdown_backend_without_path_is_a_typed_error() {
    let error = load(r#"{"memoryBackend": "markdown"}"#)
        .expect_err("markdown without a path must be refused, never a silent fallback");

    let ConfigError::InvalidValue { key, .. } = &error else {
        panic!("expected InvalidValue naming markdownPath, got: {error:?}");
    };
    assert_eq!(*key, "markdownPath");
}

#[test]
fn test_an_unknown_memory_backend_value_is_a_typed_error() {
    let error = load(r#"{"memoryBackend": "obsidian"}"#)
        .expect_err("an unknown backend must be refused, not accepted as a string");

    assert!(
        error.to_string().contains("memoryBackend"),
        "the error must name the key: {error}"
    );
    // The accepted values live in the chained serde error (InvalidShape wraps
    // it), exactly like the wrong-typed-key precedent in config_resolution.rs.
    let source = std::error::Error::source(&error)
        .and_then(|inner| inner.downcast_ref::<serde_json::Error>())
        .expect("InvalidShape must chain to the serde error");
    let rendered = source.to_string();
    assert!(
        rendered.contains("database") && rendered.contains("markdown"),
        "the error must name the accepted values: {rendered}"
    );
}

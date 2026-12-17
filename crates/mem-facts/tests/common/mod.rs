#![allow(dead_code)]

//! Issue 197 — one-time dead-pid sweep for the `mem-facts-w71-*` temp family.
//!
//! Std-only helpers shared by mem-facts integration tests; the liveness probe
//! reuses `mem_store::platform::SystemProcessProbe` exactly like the
//! `mem-store` / `mem-profile` sweeps.

use std::path::Path;
use std::sync::Once;
use std::time::{Duration, SystemTime};

use mem_store::platform::{ProcessProbe, SystemProcessProbe};

/// Minimum age before the sweep may remove a dead owner's directory.
const SWEEP_MIN_AGE: Duration = Duration::from_secs(900);

/// One flat sweep of `std::env::temp_dir()` per calling test binary.
static SWEPT: Once = Once::new();

/// `Some(pid)` iff `name` is `mem-facts-w71-[<label>-]<pid>-<counter>` with a
/// non-empty label (empty allowed for the `facts_store` store shape) and two
/// numeric tail fields. Parsed from the **right**, so a label containing digits
/// or hyphens cannot shift the pid.
fn dead_pid_from_name(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("mem-facts-w71-")?;
    let mut fields = rest.rsplit('-');
    fields.next()?.parse::<u64>().ok()?; // counter
    let pid = fields.next()?.parse::<u32>().ok()?;
    if fields.next().is_some_and(str::is_empty) {
        return None; // empty label field is malformed; absent label is allowed
    }
    Some(pid)
}

/// Best-effort removal of over-age `mem-facts-w71-*` directories whose owning
/// pid is gone. Never panics, never prints: every failure is a `continue`.
fn sweep_dead_pid_dirs(base: &Path) {
    let probe = SystemProcessProbe;
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(pid) = dead_pid_from_name(name) else {
            continue;
        };
        if probe.is_alive(pid) {
            continue; // never touch a live owner
        }
        let Ok(metadata) = entry.path().symlink_metadata() else {
            continue;
        };
        if !metadata.is_dir() {
            continue; // never follow a symlink
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let Ok(age) = SystemTime::now().duration_since(modified) else {
            continue;
        };
        if age < SWEEP_MIN_AGE {
            continue; // age rail
        }
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

/// One-time dead-pid sweep for `mem-facts-w71-*` temp dirs (issue 197).
pub fn sweep_once() {
    SWEPT.call_once(|| sweep_dead_pid_dirs(&std::env::temp_dir()));
}

#![allow(dead_code)]

//! Issue 197 — one-time dead-pid sweep for the root-package temp families.
//!
//! Std-only helper shared by root integration tests; the liveness probe reuses
//! `mem_store::platform::SystemProcessProbe` exactly like the `mem-store` /
//! `mem-profile` sweeps.

use std::path::Path;
use std::sync::Once;
use std::time::{Duration, SystemTime};

use mem_store::platform::{ProcessProbe, SystemProcessProbe};

/// Minimum age before the sweep may remove a dead owner's directory.
const SWEEP_MIN_AGE: Duration = Duration::from_secs(900);

/// One flat sweep of `std::env::temp_dir()` per calling test binary.
static SWEPT: Once = Once::new();

/// One covered root-package temp namespace. `trailing_tails` is the count of
/// numeric fields to the right of the pid field (`1` -> pid is 2nd from right,
/// `2` -> pid is 3rd from right).
struct Namespace {
    prefix: &'static str,
    trailing_tails: usize,
}

const NAMESPACES: [Namespace; 7] = [
    Namespace {
        prefix: "root-w51-",
        trailing_tails: 1,
    },
    Namespace {
        prefix: "root-drain-",
        trailing_tails: 1,
    },
    Namespace {
        prefix: "reap-cli-",
        trailing_tails: 1,
    },
    Namespace {
        prefix: "startup-inert-",
        trailing_tails: 1,
    },
    Namespace {
        prefix: "vault-port-",
        trailing_tails: 1,
    },
    Namespace {
        prefix: "opencode-mem-smoke-",
        trailing_tails: 1,
    },
    Namespace {
        prefix: "mem-roundtrip-",
        trailing_tails: 2,
    },
];

/// `Some(pid)` iff `name` matches one of the covered root namespaces with a
/// non-empty label and the exact numeric tail shape. Parsed from the
/// **right**, so a label containing digits or hyphens cannot shift the pid.
fn dead_pid_from_name(name: &str) -> Option<u32> {
    for ns in NAMESPACES {
        let Some(rest) = name.strip_prefix(ns.prefix) else {
            continue;
        };
        let mut fields = rest.rsplit('-');
        let mut shaped = true;
        for _ in 0..ns.trailing_tails {
            if fields
                .next()
                .and_then(|field| field.parse::<u64>().ok())
                .is_none()
            {
                shaped = false;
                break;
            }
        }
        if !shaped {
            return None;
        }
        let pid = fields.next().and_then(|field| field.parse::<u32>().ok())?;
        if fields.next().is_none_or(str::is_empty) {
            return None;
        }
        return Some(pid);
    }
    None
}

/// Best-effort removal of over-age covered root temp directories whose owning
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

/// One-time dead-pid sweep for root-package temp dirs (issue 197).
pub fn sweep_once() {
    SWEPT.call_once(|| sweep_dead_pid_dirs(&std::env::temp_dir()));
}

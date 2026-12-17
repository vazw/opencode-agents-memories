#![allow(dead_code)]

//! Std-only helpers shared by mem-core integration tests.
//!
//! Everything is hermetic: temp dirs live under `std::env::temp_dir()` only
//! and process environment is never mutated (tests inject `BTreeMap` envs).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// One-time dead-pid sweep of our own temp namespace (issue 197). Std-only:
// mem-core has no mem-store edge, so the liveness probe is a local fail-closed
// `/proc` check.
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod sweep {
    use std::path::Path;
    use std::sync::Once;
    use std::time::{Duration, SystemTime};

    /// Minimum age before the sweep may remove a dead owner's directory.
    const SWEEP_MIN_AGE: Duration = Duration::from_secs(900);

    /// One flat sweep of `std::env::temp_dir()` per calling test binary.
    static SWEPT: Once = Once::new();

    /// `Some(pid)` iff `name` is `opencode-mem-test-<label>-<pid>-<counter>`
    /// with a non-empty label and two numeric tail fields. Parsed from the
    /// **right**, so a label containing digits or hyphens cannot shift the pid.
    fn dead_pid_from_name(name: &str) -> Option<u32> {
        let rest = name.strip_prefix("opencode-mem-test-")?;
        let mut fields = rest.rsplit('-');
        fields.next()?.parse::<u64>().ok()?; // counter
        let pid = fields.next()?.parse::<u32>().ok()?;
        if fields.next()?.is_empty() {
            return None;
        }
        Some(pid)
    }

    /// Fail-closed: any undecidable condition answers alive, so the sweep
    /// removes nothing rather than everything. `NotFound` is confirmed absence
    /// only when procfs exposes PID 1 (under hidepid/EACCES `/proc/1`
    /// metadata errors, so every pid reads alive and the sweep is a no-op).
    fn pid_is_alive(pid: u32) -> bool {
        if !Path::new("/proc").is_dir() {
            return true; // no procfs: unobservable -> alive/no-op
        }
        let proc_pid = Path::new("/proc").join(pid.to_string());
        match std::fs::metadata(&proc_pid) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::metadata("/proc/1").is_err()
            }
            Err(_) => true, // EACCES / I/O errors cannot prove death
        }
    }

    fn owned_by_current_user(meta: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").is_ok_and(|own| own.uid() == meta.uid())
    }

    /// Best-effort removal of over-age `opencode-mem-test-*` directories whose
    /// owning pid is gone. Never panics, never prints: every failure is a
    /// `continue`.
    fn sweep_dead_pid_dirs(base: &Path) {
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
            if pid_is_alive(pid) {
                continue; // never touch a live owner
            }
            let Ok(metadata) = entry.path().symlink_metadata() else {
                continue;
            };
            if !metadata.is_dir() {
                continue; // never follow a symlink
            }
            if !owned_by_current_user(&metadata) {
                continue; // never touch a foreign owner's directory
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

    pub(super) fn sweep_once() {
        SWEPT.call_once(|| sweep_dead_pid_dirs(&std::env::temp_dir()));
    }
}

#[cfg(target_os = "linux")]
pub fn sweep_once() {
    sweep::sweep_once();
}

#[cfg(not(target_os = "linux"))]
pub fn sweep_once() {}

/// Creates a fresh unique temp directory: `opencode-mem-test-<label>-<pid>-<counter>`.
pub fn unique_temp_dir(label: &str) -> PathBuf {
    sweep_once();
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "opencode-mem-test-{label}-{}-{id}",
        std::process::id()
    ));
    // A leftover directory with the same name (aborted earlier run) must not
    // carry stale files into the test.
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("failed to create unique temp dir");
    dir
}

/// Child-mode selector set when re-execing the test binary in child mode.
pub const FIXTURE_CHILD_ENV: &str = "MEM_FIXTURE_CHILD";

/// Child output-file path (evidence file / stderr+stdout redirection base).
pub const FIXTURE_OUT_ENV: &str = "MEM_FIXTURE_OUT";

/// The child entry point's exact test name — the helper hardcodes it, so
/// every crate copying the recipe MUST name its child entry test exactly
/// this.
pub const FIXTURE_CHILD_TEST_NAME: &str = "fixture_child_entry";

/// Fixture-translation recipe helper: spawns this test binary via self
/// re-exec (`current_exe()` + `--exact fixture_child_entry --ignored`),
/// selects the child mode with `FIXTURE_CHILD_ENV=mode`, passes the
/// output-file path through `FIXTURE_OUT_ENV` plus `extra_env`, redirects
/// stdout/stderr to `<out_path>.stdout` / `<out_path>.stderr` (files, never
/// pipes — a chatty child cannot deadlock the parent), polls `try_wait()`
/// every 10 ms until `timeout`, then `kill()` + `wait()` on deadline and
/// returns a `TimedOut` error (no orphan processes, bounded wall time).
pub fn run_fixture_child(
    mode: &str,
    out_path: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    let stdout_path = out_path.with_extension("stdout");
    let stderr_path = out_path.with_extension("stderr");
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", FIXTURE_CHILD_TEST_NAME, "--ignored"])
        .env(FIXTURE_CHILD_ENV, mode)
        .env(FIXTURE_OUT_ENV, out_path)
        .envs(extra_env.iter().copied())
        .stdout(Stdio::from(fs::File::create(&stdout_path)?))
        .stderr(Stdio::from(fs::File::create(&stderr_path)?))
        .spawn()?;

    let deadline_started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if deadline_started.elapsed() > timeout {
            child.kill()?;
            child.wait()?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "fixture child exceeded the bounded deadline and was killed",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Writes `contents` to `<dir>/<name>`, creating any missing parent
/// directories (names may contain path separators).
pub fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("failed to create parent dirs for test file");
    }
    fs::write(&path, contents).expect("failed to write test file");
    path
}

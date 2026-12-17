//! issue 197 — the one-time dead-PID sweep for the `mem-facts-w71-*` family.
//!
//! One test in its own binary: `common` has no `#[test]` and no
//! static-initialiser sweep call, so the sweep's `Once` is unconsumed when the
//! trigger call below fires it. A second test here could consume the `Once`
//! first; none may be added.
//!
//! Fixtures are captured as booleans, the `Drop` cleans every directory,
//! symlink, target and the held `sleep` child, and only then are the
//! assertions made — a RED run therefore leaks neither a sentinel nor a
//! process, and the first assertion to fire names the guard that broke.

#![cfg(target_os = "linux")]

mod common;

use std::fs::FileTimes;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, SystemTime};

/// Above the sweep's 900 s rail.
const OVER_RAIL: Duration = Duration::from_secs(1200);
/// Inside the rail's (300 s, 1200 s] bracket: a rail at or below 300 s removes it.
const UNDER_RAIL: Duration = Duration::from_secs(300);

struct Fixtures {
    dirs: Vec<PathBuf>,
    links: Vec<PathBuf>,
    child: Child,
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        for link in &self.links {
            let _ = std::fs::remove_file(link);
        }
        for dir in &self.dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture_dir(base: &Path, fixtures: &mut Fixtures, name: String) -> PathBuf {
    let dir = base.join(name);
    std::fs::create_dir(&dir).expect("create hygiene fixture");
    fixtures.dirs.push(dir.clone());
    dir
}

fn backdate(path: &Path, age: Duration) {
    let when = SystemTime::now() - age;
    std::fs::set_times_nofollow(path, FileTimes::new().set_modified(when))
        .expect("backdate fixture");
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[test]
fn test_facts_sweep_removes_old_dead_pid_and_keeps_guarded_cases() {
    if !matches!(
        mem_store::platform::ProcObservability::current(),
        mem_store::platform::ProcObservability::ProcFs
    ) {
        eprintln!("temp_hygiene: no usable /proc; sweep is a no-op, nothing here is observable");
        return;
    }

    let own = std::process::id();
    let pid_max: u32 = std::fs::read_to_string("/proc/sys/kernel/pid_max")
        .expect("read /proc/sys/kernel/pid_max")
        .trim()
        .parse()
        .expect("pid_max is a number");
    let dead = pid_max + 1; // one past the ceiling: the kernel never hands it out

    // Spawned before any fixture exists, so a spawn failure cannot leak one.
    let child = Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("spawn sleep");
    let live = child.id(); // a real pid of a real foreign process, never `own`
    let base = std::env::temp_dir();
    let mut fixtures = Fixtures {
        dirs: Vec::new(),
        links: Vec::new(),
        child,
    };
    let stamp = nanos();

    // facts_store shape: empty label allowed.
    let store_shape_old = fixture_dir(&base, &mut fixtures, format!("mem-facts-w71-{dead}-{own}"));
    backdate(&store_shape_old, OVER_RAIL);

    let purge_shape_old = fixture_dir(
        &base,
        &mut fixtures,
        format!("mem-facts-w71-purge-triple-{dead}-{own}"),
    );
    backdate(&purge_shape_old, OVER_RAIL);

    // The label carries the live pid; the pid field is 2nd from the right.
    let purge_numeric_label_old = fixture_dir(
        &base,
        &mut fixtures,
        format!("mem-facts-w71-purge-live-{live}-{dead}-{own}"),
    );
    backdate(&purge_numeric_label_old, OVER_RAIL);

    let mid = fixture_dir(
        &base,
        &mut fixtures,
        format!("mem-facts-w71-{dead}-{}", own + 1),
    );
    backdate(&mid, UNDER_RAIL);

    let fresh = fixture_dir(
        &base,
        &mut fixtures,
        format!("mem-facts-w71-{dead}-{}", own + 2),
    );

    let live_dir = fixture_dir(
        &base,
        &mut fixtures,
        format!("mem-facts-w71-hygiene-livepid-{live}-{own}"),
    );
    backdate(&live_dir, OVER_RAIL);

    let shape = fixture_dir(
        &base,
        &mut fixtures,
        format!("mem-facts-w71-hygiene-shape-{dead}"),
    );
    backdate(&shape, OVER_RAIL);

    let foreign = fixture_dir(
        &base,
        &mut fixtures,
        format!("foreign-ns-hygiene-{dead}-{own}"),
    );
    backdate(&foreign, OVER_RAIL);

    let target = fixture_dir(
        &base,
        &mut fixtures,
        format!("hygiene-symlink-target-{stamp}"),
    );
    backdate(&target, OVER_RAIL);
    let link = base.join(format!("mem-facts-w71-hygiene-link-{dead}-{own}"));
    symlink(&target, &link).expect("create symlink fixture");
    backdate(&link, OVER_RAIL);
    fixtures.links.push(link.clone());

    // The stub is a no-op on RED; on GREEN this fires the one-time sweep.
    common::sweep_once();

    let store_shape_gone = !store_shape_old.exists();
    let purge_shape_gone = !purge_shape_old.exists();
    let numeric_label_gone = !purge_numeric_label_old.exists();
    let mid_kept = mid.exists();
    let fresh_kept = fresh.exists();
    let live_kept = live_dir.exists();
    let shape_kept = shape.exists();
    let foreign_kept = foreign.exists();
    let link_kept = std::fs::symlink_metadata(&link).is_ok();
    let target_kept = target.exists();

    drop(fixtures);

    assert!(
        store_shape_gone,
        "empty-label store shape + dead pid + over-age mtime not swept"
    );
    assert!(
        purge_shape_gone,
        "purge shape + dead pid + over-age mtime not swept"
    );
    assert!(
        numeric_label_gone,
        "numeric label shifted the pid parse off the 2nd-from-right tail"
    );
    assert!(mid_kept, "dead pid + 300 s removed despite the rail");
    assert!(fresh_kept, "fresh dir removed");
    assert!(live_kept, "foreign live pid's dir removed");
    assert!(shape_kept, "non-canonical 1-tail name removed");
    assert!(foreign_kept, "foreign namespace removed");
    assert!(link_kept, "symlink fixture removed");
    assert!(target_kept, "symlink target dir removed");
}

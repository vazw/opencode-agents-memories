//! Issue 188 (i) — capture-summary erase predicate cost at the configured cap.
//!
//! Tracked probe source: `docs/evidence/capture-summary-erase-20261210/measure188_predicate.rs`.
//! Copied into `crates/mem-store/tests/` to compile against `tests/common/mod.rs`.
//! Blueprint: `20261210-1904-measure-188-erase-r5`.
//!
//! Synthetic shards only: one reused 768-lane vector, `tags_vector: None`. The
//! DELETE text is the PLANNED constant (no `DELETE_…_BY_SESSION` exists at
//! HEAD); it mirrors `GET_MEMORIES_BY_SESSION_ID` (`sql.rs:451-456`).

mod common;

use std::path::{Path, PathBuf};
use std::time::Instant;

use mem_store::config::StoreConfig;
use mem_store::db::{
    BatchMode, ConnectFactory, ConnectOptions, Db, DbHandle, Row, Value, query_one,
    turso_connect_factory,
};
use mem_store::platform::Platform;
use mem_store::vector::{MemoryInsert, get_memories_by_session_id, insert_vector_statement};

/// Production constants (`crates/mem-core/src/config/schema.rs:738,755`).
const DIMS: u32 = 768;
const CAP: u32 = 50_000;
const TARGET_SESSION: &str = "sess-188";
const CONTAINER_TAG: &str = "opencode_project_0123456789abcdef";

const COUNT_SQL: &str = "SELECT COUNT(*) AS count FROM memories \
     WHERE session_id = ? OR (session_id IS NULL AND metadata LIKE ?)";
const DELETE_SQL: &str = "DELETE FROM memories WHERE session_id = ? \
     OR (session_id IS NULL AND metadata LIKE ?)";

fn like_pattern(session: &str) -> String {
    format!(r#"%"sessionID":"{session}"%"#)
}

fn free_kb(path: &Path) -> u64 {
    let out = std::process::Command::new("df")
        .arg("-Pk")
        .arg(path)
        .output()
        .expect("df is on PATH");
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1).expect("df output has a data row");
    let cols: Vec<&str> = line.split_whitespace().collect();
    cols[3].parse().expect("df free-kb column")
}

fn p50(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

fn max_of(samples: &[f64]) -> f64 {
    samples.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
}

/// Nearest-rank percentile over a sorted copy.
fn p90(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let index = (((sorted.len() - 1) as f64) * 0.9).round() as usize;
    sorted[index]
}

/// Pre-registered band from the scope-total release p50 (blueprint table).
fn band(scope_total_ms: f64) -> u8 {
    if scope_total_ms <= 50.0 {
        1
    } else if scope_total_ms <= 250.0 {
        2
    } else if scope_total_ms <= 1_000.0 {
        3
    } else {
        4
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(suffix);
    PathBuf::from(text)
}

async fn open_db(path: &Path, config: &StoreConfig) -> DbHandle {
    let options = ConnectOptions::for_config(config, Platform::current());
    turso_connect_factory()
        .connect(path.to_path_buf(), options)
        .await
        .expect("open synthetic shard")
}

fn make_insert(arm: &str, index: usize, rows: usize, vector: &[f32]) -> MemoryInsert {
    // 5 rows of the target session, one tenth (rows / 10) on another session,
    // remainder NULL session with no `sessionID` in metadata (the expensive OR
    // branch). The share is percentage-based, not a fixed ~100 rows: at 50,000
    // rows a fixed 100 would be 0.2 %, not the spec'd 10 % (review-1 defect 3).
    let foreign = rows / 10;
    let (session, metadata) = if index < 5 {
        (
            Some(TARGET_SESSION.to_string()),
            Some(format!(
                r#"{{"source":"auto-capture","sessionID":"{TARGET_SESSION}"}}"#
            )),
        )
    } else if index < 5 + foreign {
        (Some("other-session".to_string()), None)
    } else {
        (None, None)
    };
    MemoryInsert {
        id: format!("{arm}-{index:08}"),
        content: "filler".to_string(),
        vector: vector.to_vec(),
        tags_vector: None,
        container_tag: CONTAINER_TAG.to_string(),
        tags: None,
        memory_type: None,
        created_at: index as i64,
        updated_at: index as i64,
        metadata,
        session_id: session,
        display_name: None,
        user_name: None,
        user_email: None,
        project_path: None,
        project_name: None,
        git_repo_url: None,
        source_prompt_created_at: None,
    }
}

async fn build_shard(arm: &str, path: &Path, config: &StoreConfig, rows: usize, vector: &[f32]) {
    let db = open_db(path, config).await;
    let migrations = mem_store::schema_migrations::memory_shard_migrations(DIMS);
    mem_store::schema_migrations::apply_schema_migrations(
        db.as_ref(),
        &migrations,
        &mem_store::schema_migrations::MigrationOptions {
            db_path: None,
            label: "memory-shard",
            max_known: 4,
        },
        None,
    )
    .await
    .expect("apply the full memory-shard migration set");

    let inserts: Vec<MemoryInsert> = (0..rows)
        .map(|i| make_insert(arm, i, rows, vector))
        .collect();
    for chunk in inserts.chunks(500) {
        let statements = chunk
            .iter()
            .map(|insert| insert_vector_statement(insert).expect("insert statement"))
            .collect();
        db.batch(statements, BatchMode::Write)
            .await
            .expect("insert filler batch");
    }

    // Copy hygiene: checkpoint the WAL, then drop so the copy has no live
    // handle and no uncheckpointed WAL (r2 defect).
    db.query("PRAGMA wal_checkpoint(TRUNCATE)", Vec::new())
        .await
        .expect("truncating checkpoint");
    drop(db);
}

async fn explain_plan(db: &dyn Db, sql: &str, params: Vec<Value>) -> String {
    let rows: Vec<Row> = db
        .query(&format!("EXPLAIN QUERY PLAN {sql}"), params)
        .await
        .expect("explain query plan");
    rows.iter()
        .filter_map(|row| row.text("detail"))
        .collect::<Vec<_>>()
        .join(" | ")
}

struct ShardStats {
    count_p50: f64,
    star_p50: Option<f64>,
    delete_p50: f64,
    delete_max: f64,
    delete_cold: f64,
    plan: String,
    delete_plan: String,
    not_measured: bool,
}

async fn measure_shard(
    arm: &str,
    source: &Path,
    config: &StoreConfig,
    rows: usize,
    copies: usize,
    select_star: bool,
) -> ShardStats {
    // Reads on the checkpointed source (identical bytes to every copy).
    let read = open_db(source, config).await;
    let params = || {
        vec![
            Value::Text(TARGET_SESSION.to_string()),
            Value::Text(like_pattern(TARGET_SESSION)),
        ]
    };
    let mut count_samples = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        let _ = query_one(read.as_ref(), COUNT_SQL, params())
            .await
            .expect("predicate count");
        count_samples.push(start.elapsed().as_secs_f64() * 1_000.0);
    }
    let mut star_samples = Vec::new();
    if select_star {
        for _ in 0..5 {
            let start = Instant::now();
            let _ = get_memories_by_session_id(read.as_ref(), TARGET_SESSION)
                .await
                .expect("select star");
            star_samples.push(start.elapsed().as_secs_f64() * 1_000.0);
        }
    }
    let plan = explain_plan(read.as_ref(), COUNT_SQL, params()).await;
    let delete_plan = explain_plan(read.as_ref(), DELETE_SQL, params()).await;
    // Load-bearing invariant: the COUNT and the DELETE must share ONE plan, so
    // pricing the COUNT prices the DELETE. The blueprint pre-registered a
    // `SCAN memories` expectation; the measured plan is a MULTI-INDEX OR over
    // `idx_session_id` (both OR branches are indexable), which the record
    // must state as a refutation, not hide.
    assert_eq!(
        plan, delete_plan,
        "arm {arm}: COUNT and DELETE must share one plan (`{plan}` vs `{delete_plan}`)"
    );
    assert!(
        plan.contains("idx_session_id") || plan.contains("SCAN memories"),
        "arm {arm}: the predicate must use the session index or a scan, got `{plan}`"
    );
    drop(read);

    // Fresh byte copies, one DELETE per copy (one autocommit statement).
    let mut delete_samples = Vec::new();
    let mut cold = f64::NAN;
    for rep in 0..copies {
        let copy_path = with_suffix(source, &format!(".copy{rep}.db"));
        std::fs::copy(source, &copy_path).expect("copy checkpointed shard");
        let wal = with_suffix(source, "-wal");
        if wal.exists() {
            std::fs::copy(&wal, with_suffix(&copy_path, "-wal")).expect("copy surviving wal");
        }
        let copy = open_db(&copy_path, config).await;
        let before = query_one(
            copy.as_ref(),
            "SELECT COUNT(*) AS count FROM memories",
            Vec::new(),
        )
        .await
        .expect("copy count")
        .and_then(|row| row.i64("count"))
        .unwrap_or(0);
        assert_eq!(
            before as usize, rows,
            "arm {arm} copy {rep}: row count must equal the inserted count before the DELETE"
        );

        let start = Instant::now();
        copy.execute(DELETE_SQL, params())
            .await
            .expect("delete by session");
        let elapsed = start.elapsed().as_secs_f64() * 1_000.0;
        if rep == 0 {
            cold = elapsed;
        }
        delete_samples.push(elapsed);

        let remaining = query_one(copy.as_ref(), COUNT_SQL, params())
            .await
            .expect("remaining count")
            .and_then(|row| row.i64("count"))
            .unwrap_or(-1);
        assert_eq!(
            remaining, 0,
            "arm {arm} copy {rep}: no target rows may remain"
        );
        drop(copy);
        for path in [
            copy_path.clone(),
            with_suffix(&copy_path, "-wal"),
            with_suffix(&copy_path, "-shm"),
        ] {
            let _ = std::fs::remove_file(path);
        }
    }

    ShardStats {
        count_p50: p50(&count_samples),
        star_p50: if select_star {
            Some(p50(&star_samples))
        } else {
            None
        },
        delete_p50: p50(&delete_samples),
        delete_max: max_of(&delete_samples),
        delete_cold: cold,
        plan,
        delete_plan,
        not_measured: !select_star,
    }
}

#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn measure_188_predicate_ladder() {
    let raw = PathBuf::from(std::env::var("RAW").expect("RAW must be exported (Step 0)"));
    let scratch = raw.parent().expect("RAW has a parent").to_path_buf();
    let free = free_kb(&scratch);
    assert!(
        free >= 20 * 1024 * 1024,
        "scratch {scratch:?} has {free} kB free; the probe aborts below 20 GiB"
    );

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let banded = profile == "release";
    let vector = vec![1.0_f32; DIMS as usize];
    let base = scratch.join(format!("probe-predicate-{}", std::process::id()));

    // Arm, shard count, rows per shard. All filler; tags_vector: None.
    let arms: [(&str, usize, usize); 6] = [
        ("A", 1, 1_000),
        ("B", 4, 1_000),
        ("C", 8, 1_000),
        ("D", 1, 2_000),
        ("E", 1, 50_000),
        ("F", 4, 50_000),
    ];

    let mut lines = Vec::new();
    for (arm, shards, rows) in arms {
        let arm_dir = base.join(arm);
        std::fs::create_dir_all(&arm_dir).expect("arm dir");
        let config = StoreConfig {
            storage_path: arm_dir.clone(),
            embedding_dimensions: DIMS,
            embedding_model: "measure-188".to_string(),
            max_vectors_per_shard: CAP,
            container_tag_prefix: "opencode".to_string(),
            database_encryption_enabled: false,
            database_encryption_cipher: "aes256gcm".to_string(),
            database_encryption_key: None,
            allow_unguarded_open: false,
        };
        assert_eq!(config.embedding_dimensions, DIMS);
        assert_eq!(config.max_vectors_per_shard, CAP);

        let select_star = matches!(arm, "A" | "B" | "C" | "D");
        let copies = if select_star { 5 } else { 3 };
        let mut shard_p50s = Vec::new();
        let mut shard_maxes = Vec::new();
        let mut cold = f64::NAN;
        let mut count_p50s = Vec::new();
        let mut star_p50s = Vec::new();
        let mut not_measured = false;
        let mut plan = String::new();
        let mut delete_plan = String::new();

        for index in 0..shards {
            let path = arm_dir.join(format!("shard-{index}.db"));
            build_shard(arm, &path, &config, rows, &vector).await;
            let stats = measure_shard(arm, &path, &config, rows, copies, select_star).await;
            if index == 0 {
                cold = stats.delete_cold;
                plan = stats.plan.clone();
                delete_plan = stats.delete_plan.clone();
            }
            shard_p50s.push(stats.delete_p50);
            shard_maxes.push(stats.delete_max);
            count_p50s.push(stats.count_p50);
            if let Some(star) = stats.star_p50 {
                star_p50s.push(star);
            }
            not_measured = stats.not_measured;
            let _ = std::fs::remove_file(&path);
        }

        let scope_total_p50: f64 = shard_p50s.iter().sum();
        let scope_total_max: f64 = shard_maxes.iter().sum();
        let count_p50: f64 = count_p50s.iter().sum();
        let star = if not_measured {
            "NOT-MEASURED".to_string()
        } else {
            format!("{:.3}", star_p50s.iter().sum::<f64>())
        };
        let band_text = if banded {
            band(scope_total_p50).to_string()
        } else {
            "n/a".to_string()
        };

        let line = format!(
            "arm={arm} profile={profile} shards={shards} rows={rows} n={copies} \
             select_count_p50_ms={count_p50:.3} select_star_p50_ms={star} \
             delete_cold_ms={cold:.3} delete_shard_p50_ms={:.3} delete_p50_ms={scope_total_p50:.3} \
             delete_max_ms={scope_total_max:.3} remaining=0 band={band_text} \
             plan=\"{plan}\" delete_plan=\"{delete_plan}\" tags_vector=None",
            p50(&shard_p50s),
        );
        println!("{line}");
        lines.push(line);

        let _ = std::fs::remove_dir_all(&arm_dir);
    }

    std::fs::create_dir_all(&raw).expect("raw dir");
    std::fs::write(raw.join("predicate-lines.txt"), lines.join("\n") + "\n")
        .expect("write predicate-lines.txt");
    let _ = std::fs::remove_dir_all(&base);
}

/// Band distributions: a single run is not a band (review-1 defect 2).
///
/// `MEASURE188_ARMS="A:20,B:20,C:20"` selects arms and iterations; each
/// iteration is a FRESH construction (new directory, full migration set, the
/// arm's inserts, `wal_checkpoint(TRUNCATE)`, five fresh copies per shard) and
/// the scope total is that construction's sum of per-shard DELETE p50s.
/// Release only: bands are keyed to it. Unset env ⇒ the test prints and returns
/// so the plain ladder run stays green.
#[mem_store::tokio::test(crate = "mem_store::tokio")]
async fn measure_188_distribution() {
    let Ok(spec) = std::env::var("MEASURE188_ARMS") else {
        println!("distribution_skipped=MEASURE188_ARMS unset");
        return;
    };
    assert!(
        !cfg!(debug_assertions),
        "bands are keyed to release; run with --release"
    );
    let raw = PathBuf::from(std::env::var("RAW").expect("RAW must be exported (Step 0)"));
    let vector = vec![1.0_f32; DIMS as usize];
    let table: [(&str, usize, usize); 6] = [
        ("A", 1, 1_000),
        ("B", 4, 1_000),
        ("C", 8, 1_000),
        ("D", 1, 2_000),
        ("E", 1, 50_000),
        ("F", 4, 50_000),
    ];

    for part in spec.split(',') {
        let (arm, count) = part
            .split_once(':')
            .unwrap_or_else(|| panic!("arm spec `{part}` is not `ARM:N`"));
        let iterations: usize = count
            .parse()
            .unwrap_or_else(|_| panic!("iteration count `{count}` is not a number"));
        let (_, shards, rows) = table
            .iter()
            .copied()
            .find(|(candidate, _, _)| *candidate == arm)
            .unwrap_or_else(|| panic!("unknown arm `{arm}`"));

        let base = raw.join(format!("dist-{arm}-{}", std::process::id()));
        let mut scopes = Vec::new();
        for iteration in 0..iterations {
            let arm_dir = base.join(format!("iter-{iteration}"));
            std::fs::create_dir_all(&arm_dir).expect("arm dir");
            let config = StoreConfig {
                storage_path: arm_dir.clone(),
                embedding_dimensions: DIMS,
                embedding_model: "measure-188".to_string(),
                max_vectors_per_shard: CAP,
                container_tag_prefix: "opencode".to_string(),
                database_encryption_enabled: false,
                database_encryption_cipher: "aes256gcm".to_string(),
                database_encryption_key: None,
                allow_unguarded_open: false,
            };
            let mut shard_p50s = Vec::new();
            for index in 0..shards {
                let path = arm_dir.join(format!("shard-{index}.db"));
                build_shard(arm, &path, &config, rows, &vector).await;
                let stats = measure_shard(arm, &path, &config, rows, 5, false).await;
                shard_p50s.push(stats.delete_p50);
                let _ = std::fs::remove_file(&path);
            }
            let scope_total: f64 = shard_p50s.iter().sum();
            println!(
                "iter={iteration:02} arm={arm} shards={shards} rows={rows} \
                 scope_total_delete_p50_ms={scope_total:.3} band={}",
                band(scope_total)
            );
            scopes.push(scope_total);
            let _ = std::fs::remove_dir_all(&arm_dir);
        }
        let _ = std::fs::remove_dir_all(&base);
        println!(
            "dist arm={arm} profile=release rows={rows} iterations={iterations} \
             min={:.3} p50={:.3} p90={:.3} max={:.3} band_p50={} band_min={} band_max={}",
            scopes.iter().cloned().fold(f64::INFINITY, f64::min),
            p50(&scopes),
            p90(&scopes),
            max_of(&scopes),
            band(p50(&scopes)),
            band(scopes.iter().cloned().fold(f64::INFINITY, f64::min)),
            band(max_of(&scopes)),
        );
    }
}

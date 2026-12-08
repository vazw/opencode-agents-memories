//! The `--mode=reconcile-markdown` CLI process contract (blueprint
//! 20261208-1103-markdown-vault-r5, Step 6).
//!
//! A REAL binary indexes a real folder into a real storage root against a
//! loopback OpenAI-compatible embedding stub, so the fixture reconciler writes
//! rows offline (a fresh root cannot embed locally — its ONNX cache is empty).
//! The mismatch run proves a wrong token exits `64` and deletes nothing; the
//! passing run proves the printed token is the one that applies.
//!
//! The ~45-line stub is a deliberate duplicate of
//! `crates/mem-bridge/tests/reembed_scope_cli.rs:39-122`: root `tests/` has no
//! shared module for it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use mem_store::serde_json;

// ---------------------------------------------------------------------------
// The loopback embedding stub
// ---------------------------------------------------------------------------

/// The OpenAI-compatible stub: answers every request with a 4-dim vector.
struct Stub {
    base_url: String,
}

fn start_stub() -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the stub");
    let port = listener.local_addr().expect("stub addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = read_request(&mut stream);
            let response = r#"{"data":[{"embedding":[1.0,0.0,0.0,0.0]}]}"#;
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .as_bytes(),
            );
            let _ = stream.flush();
        }
    });
    Stub {
        base_url: format!("http://127.0.0.1:{port}/v1"),
    }
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(header_end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buffer[..header_end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if buffer.len() >= header_end + 4 + length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

// ---------------------------------------------------------------------------
// The fixture
// ---------------------------------------------------------------------------

/// A dropped temp directory.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "opencode-markdown-cli-{label}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// One fixture: a temp `HOME` whose config selects the markdown backend, a
/// notes folder, a project cwd (the scope), and a storage root.
struct Fixture {
    home: TempDir,
    project: TempDir,
    notes: TempDir,
    storage: TempDir,
}

impl Fixture {
    fn new(label: &str, base_url: &str) -> Self {
        let fixture = Self {
            home: TempDir::new(&format!("{label}-home")),
            project: TempDir::new(&format!("{label}-project")),
            notes: TempDir::new(&format!("{label}-notes")),
            storage: TempDir::new(&format!("{label}-storage")),
        };
        let config_dir = fixture.home.path().join(".config").join("opencode");
        std::fs::create_dir_all(&config_dir).expect("create the config dir");
        let body = format!(
            r#"{{"memoryBackend":"markdown","markdownPath":"{}","embeddingModel":"test-model","embeddingDimensions":4,"embeddingApiUrl":"{base_url}","embeddingApiKey":"test-key"}}"#,
            fixture.notes.path().display()
        );
        std::fs::write(config_dir.join("opencode-mem.jsonc"), body).expect("write the config");
        fixture
    }

    /// Writes a note at the notes root.
    fn write_note(&self, name: &str, body: &str) {
        std::fs::write(self.notes.path().join(name), body).expect("write the note");
    }

    /// Runs the CLI; `extra` carries `--confirm <token>` when a pass applies.
    fn run(&self, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_opencode-agents-memory"))
            .arg("--mode=reconcile-markdown")
            .args(["--storage-root", &self.storage.path().display().to_string()])
            .args(extra)
            .env_clear()
            .env("HOME", self.home.path())
            .current_dir(self.project.path())
            .stdin(Stdio::null())
            .output()
            .expect("spawn the binary")
    }
}

/// The one JSON line a successful run prints.
fn report_line(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "exactly one JSON line on stdout, got {stdout:?} (stderr: {})",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(lines[0]).expect("the line is JSON")
}

fn code(output: &Output) -> Option<i32> {
    output.status.code()
}

#[test]
fn test_cli_confirm_mismatch_exits_64_and_deletes_nothing() {
    let stub = start_stub();
    let fixture = Fixture::new("mismatch", &stub.base_url);
    fixture.write_note("a.md", "Alpha body.");
    fixture.write_note("b.md", "Beta body.");

    // Index both notes.
    let seeded = fixture.run(&[]);
    assert_eq!(
        code(&seeded),
        Some(0),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let report = report_line(&seeded);
    assert_eq!(report["scanned"], 2);
    assert_eq!(report["upserted"], 2);
    assert_eq!(report["deleted"], 0);

    // One note vanishes: the pass reports it and hands out a token.
    std::fs::remove_file(fixture.notes.path().join("b.md")).expect("remove the note");
    let reporting = fixture.run(&[]);
    assert_eq!(
        code(&reporting),
        Some(0),
        "{}",
        String::from_utf8_lossy(&reporting.stderr)
    );
    let report = report_line(&reporting);
    assert_eq!(report["deleted"], 0, "report-only deletes nothing");
    assert_eq!(report["missingOnDisk"], serde_json::json!(["b.md"]));
    let token = report["confirmation"]
        .as_str()
        .expect("a non-empty missing set hands out a token")
        .to_string();
    assert!(
        token.starts_with("1:"),
        "the token counts the missing set: {token}"
    );

    // The wrong token is refused with the current one, and nothing is deleted.
    let refused = fixture.run(&["--confirm", "0:00000000"]);
    assert_eq!(
        code(&refused),
        Some(64),
        "a mismatch is a usage refusal: {}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("\"event\":\"markdown.confirmation_mismatch\""),
        "the refusal is the named structured line: {stderr}"
    );
    assert!(
        stderr.contains(&format!("\"expected\":\"{token}\"")),
        "the refusal carries the current token: {stderr}"
    );
    assert!(
        refused.stdout.is_empty(),
        "a refusal prints no report: {:?}",
        String::from_utf8_lossy(&refused.stdout)
    );

    // The rows survived: the next report still sees the same missing note.
    let after = fixture.run(&[]);
    assert_eq!(code(&after), Some(0));
    let after_report = report_line(&after);
    assert_eq!(after_report["missingOnDisk"], serde_json::json!(["b.md"]));
    assert_eq!(after_report["confirmation"], serde_json::json!(token));

    // The matching token deletes exactly the vanished row.
    let applied = fixture.run(&["--confirm", &token]);
    assert_eq!(
        code(&applied),
        Some(0),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let applied_report = report_line(&applied);
    assert_eq!(applied_report["deleted"], 1);

    let healed = fixture.run(&[]);
    assert_eq!(code(&healed), Some(0));
    let healed_report = report_line(&healed);
    assert_eq!(healed_report["missingOnDisk"], serde_json::json!([]));
    assert_eq!(healed_report["scanned"], 1);
    assert_eq!(healed_report["unchanged"], 1);
    assert_eq!(healed_report["confirmation"], serde_json::Value::Null);
}

#[test]
fn test_cli_without_the_markdown_backend_is_refused_before_any_store_open() {
    let stub = start_stub();
    let fixture = Fixture::new("database", &stub.base_url);
    // Rewrite the config to the shipped default backend.
    let config_dir = fixture.home.path().join(".config").join("opencode");
    std::fs::write(
        config_dir.join("opencode-mem.jsonc"),
        format!(
            r#"{{"embeddingModel":"test-model","embeddingDimensions":4,"embeddingApiUrl":"{}","embeddingApiKey":"test-key"}}"#,
            stub.base_url
        ),
    )
    .expect("write the config");

    let refused = fixture.run(&[]);
    assert_eq!(
        code(&refused),
        Some(64),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("\"event\":\"markdown.not_enabled\""),
        "the refusal is named: {stderr}"
    );
    assert!(refused.stdout.is_empty());
}

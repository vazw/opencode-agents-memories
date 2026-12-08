//! The markdown poll's launch contract (blueprint
//! 20261208-1103-markdown-vault-r5, Step 7).
//!
//! A real engine is launched with `memoryBackend: markdown`; the poll must run
//! **one pass immediately**, emit `markdown.pass` before EOF, and exit `0`
//! within a test-local 30 s watchdog. Closing stdin only AFTER that line exists
//! is load-bearing: the poll is a detached task and a premature EOF would
//! cancel the first pass.
//!
//! The fixture embeds through a loopback OpenAI-compatible stub because a fresh
//! storage root has no local ONNX cache. The ~45-line stub is a deliberate
//! duplicate of `crates/mem-bridge/tests/reembed_scope_cli.rs:39-122`; root
//! `tests/` has no shared module for it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use mem_core::config::Config;
use mem_portability::facts::FactStore;
use mem_store::config::StoreConfig;
use mem_store::connection::ConnectionManager;
use mem_store::platform::{Platform, SystemProcessProbe};
use mem_store::shard_manager::ShardManager;
use mem_web::api::store_adapter::ProductionFacts;
use opencode_agents_memory::markdown_port::container_tag_for;

const NOTES: [&str; 3] = ["alpha.md", "beta.md", "notes/gamma.md"];

/// The bounded waits: the event must appear, and the process must exit, well
/// inside these. Not importable from `tests/engine_shutdown.rs` by design.
const PASS_BOUND: Duration = Duration::from_secs(30);
const EXIT_BOUND: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const ACK_BOUND: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------------------
// The loopback embedding stub
// ---------------------------------------------------------------------------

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

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind :0")
        .local_addr()
        .expect("local addr")
        .port()
}

/// A scratch tree under `.tmp/scratch` (the repo's approved scratch root).
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(base_url: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".tmp")
            .join("scratch")
            .join("markdown-poll")
            .join(format!("run-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["home", "storage", "notes", "project", "dist"] {
            std::fs::create_dir_all(root.join(dir)).expect("create the scratch dir");
        }
        std::fs::write(root.join("dist").join("index.html"), "<!doctype html>")
            .expect("write index.html");
        let config_dir = root.join("home").join(".config").join("opencode");
        std::fs::create_dir_all(&config_dir).expect("create the config dir");
        std::fs::write(
            config_dir.join("opencode-mem.jsonc"),
            format!(
                r#"{{"memoryBackend":"markdown","markdownPath":"{}","embeddingModel":"test-model","embeddingDimensions":4,"embeddingApiUrl":"{base_url}","embeddingApiKey":"test-key"}}"#,
                root.join("notes").display()
            ),
        )
        .expect("write the config");

        for (index, rel) in NOTES.iter().enumerate() {
            let path = root.join("notes").join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create the note's directory");
            }
            std::fs::write(path, format!("Note body {index}.\n")).expect("write the note");
        }
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn storage(&self) -> PathBuf {
        self.root.join("storage")
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn config(&self) -> Config {
        let env: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::from([(
            "HOME".to_string(),
            self.home().display().to_string(),
        )]);
        Config::load(&mem_core::config::ConfigPaths::standard(self.home()), &env)
            .expect("resolve the fixture config")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// One child engine on the stdio pipe.
struct Engine {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr_path: PathBuf,
}

impl Engine {
    fn spawn(fixture: &Fixture) -> Self {
        let storage = fixture.storage();
        let stderr_path = storage.join("engine.err");
        let stderr = std::fs::File::create(&stderr_path).expect("create the stderr capture file");
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-agents-memory"));
        command
            .arg("--mode=stdio")
            .args(["--storage-root", &storage.display().to_string()])
            .args(["--web-port", &free_port().to_string()])
            .args([
                "--web-dist",
                &fixture.root.join("dist").display().to_string(),
            ])
            .current_dir(fixture.project())
            .env_clear()
            .env("HOME", fixture.home())
            .env("XDG_STATE_HOME", fixture.home().join("state"))
            .env("OPENCODE_MEM_WEB_HOST", "127.0.0.1")
            .env("OPENCODE_MEM_LOG_FILE", storage.join("opencode-mem.log"))
            .env(
                "PATH",
                std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr));
        let mut child = command.spawn().expect("the engine binary spawns");
        let stdin = child.stdin.take().expect("engine stdin");
        let stdout = child.stdout.take().expect("engine stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child: Some(child),
            stdin: Some(stdin),
            lines,
            stderr_path,
        }
    }

    fn hello(&mut self) {
        let stdin = self.stdin.as_mut().expect("engine stdin open");
        stdin
            .write_all(
                b"{\"id\":\"hello-1\",\"jsonrpc\":\"2.0\",\"method\":\"hello\",\"params\":{\"client\":\"opencode-mem-plugin\",\"min_protocol\":\"1.0.0\",\"protocol\":\"1.0.0\"}}\n",
            )
            .expect("write hello");
        stdin.flush().expect("flush hello");
        let response = self
            .lines
            .recv_timeout(ACK_BOUND)
            .expect("the engine answers the handshake");
        assert!(
            response.contains(r#""protocol":"1.0.0""#),
            "the handshake answered the protocol line: {response}"
        );
    }

    fn stderr_text(&self) -> String {
        std::fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    /// Waits for the first pass's structured line, bounded.
    fn wait_for_pass(&self, bound: Duration) -> String {
        let started = Instant::now();
        loop {
            if let Some(line) = self
                .stderr_text()
                .lines()
                .find(|line| line.contains(r#""event":"markdown.pass""#))
            {
                return line.to_string();
            }
            assert!(
                started.elapsed() < bound,
                "the poll never wrote markdown.pass within {bound:?}:\n{}",
                self.stderr_text()
            );
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let child = self.child.as_mut().expect("engine alive");
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(
                started.elapsed() < EXIT_BOUND,
                "the engine never exited within {EXIT_BOUND:?}"
            );
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

/// The store's view of the launch project's container.
fn read_rows(fixture: &Fixture, container_tag: &str) -> Vec<mem_portability::ExportedMemory> {
    let env: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::from([(
        "HOME".to_string(),
        fixture.home().display().to_string(),
    )]);
    let config = Config::load(
        &mem_core::config::ConfigPaths::standard(fixture.home()),
        &env,
    )
    .expect("resolve the fixture config");
    let mut store: StoreConfig = mem_store::config::from_core(&config);
    store.storage_path = fixture.storage();
    let connections = Arc::new(ConnectionManager::new(
        store.storage_path.clone(),
        store.clone(),
        Platform::current(),
        Arc::new(mem_store::db::turso_connect_factory()),
    ));
    let shards = Arc::new(ShardManager::new(
        store.storage_path.clone(),
        store,
        connections,
        Arc::new(SystemProcessProbe),
        None,
    ));
    let runtime = mem_store::tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build the helper runtime");
    runtime
        .block_on(ProductionFacts::new(shards).list_memories(container_tag))
        .expect("the store lists the container")
}

#[test]
fn test_first_pass_writes_rows_before_shutdown() {
    let stub = start_stub();
    let fixture = Fixture::new(&stub.base_url);
    let config = fixture.config();
    let tag = container_tag_for(&config, &fixture.project())
        .expect("the launch project resolves to a container tag");

    let mut engine = Engine::spawn(&fixture);
    engine.hello();

    // EOF only after the first pass announced itself.
    let pass = engine.wait_for_pass(PASS_BOUND);
    assert!(
        pass.contains(r#""event":"markdown.pass""#),
        "the pass line is the poll's observable: {pass}"
    );
    assert!(
        pass.contains(r#""upserted":3"#),
        "the first pass indexes all three notes: {pass}"
    );

    engine.close_stdin();
    let status = engine.wait_exit();
    assert_eq!(status.code(), Some(0), "the engine exits cleanly");

    let rows = read_rows(&fixture, &tag);
    assert_eq!(rows.len(), NOTES.len(), "one row per note");
    let mut rel_paths: Vec<String> = rows
        .iter()
        .map(|row| {
            row.metadata
                .as_ref()
                .and_then(|metadata| metadata.get("markdownRelPath"))
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    rel_paths.sort();
    assert_eq!(
        rel_paths,
        vec![
            "alpha.md".to_string(),
            "beta.md".to_string(),
            "notes/gamma.md".to_string(),
        ],
        "the tempdir's notes are rows carrying their rel path"
    );
}

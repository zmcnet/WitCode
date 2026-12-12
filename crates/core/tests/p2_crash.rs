//! P2-D：会话日志崩溃 / 恢复集成测试。
//!
//! 写入子进程采用“测试二进制自调用”模式：父测试用 `current_exe()` 重新执行
//! 本测试二进制，通过环境变量 `WITCODE_P2_CRASH_CHILD=1` 进入写入器模式，
//! 并通过 libtest 的 `--` 分隔符传入 `--root`、`--session`、`--count`、
//! `--pause-ms`。这样无需额外构建 example，也不依赖固定 target 路径。

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;
use witcode_core::events::Event;
use witcode_core::session::{SessionMeta, SessionPaths, SessionStore};

const SESSION_ID: &str = "0199c0f0-0000-7000-8000-00000000c2a5";
const CHILD_ENV: &str = "WITCODE_P2_CRASH_CHILD";
const CHILD_TEST_NAME: &str = "writer_child_entry";
const MARKER: &str = "p2-crash";
const WRITER_COUNT: u64 = 5_000;
const MIN_ACKS: usize = 220;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn open_store(root: &Path) -> SessionStore {
    SessionStore::open(root).expect("open session store")
}

fn create_session(store: &SessionStore, session_id: &str) {
    let meta = SessionMeta::new(session_id, "p2-crash-workspace", "C:/p2-crash-workspace");
    store.create_session(meta).expect("create session metadata");
}

fn event(session_id: &str, kind: &str, payload: Value) -> Event {
    Event::new_session(session_id, kind, payload).expect("construct session event")
}

fn message(session_id: &str, n: u64) -> Event {
    event(
        session_id,
        "message/user",
        json!({"marker": MARKER, "n": n}),
    )
}

fn session_created(session_id: &str) -> Event {
    event(
        session_id,
        "session/created",
        json!({
            "workspace_key": "p2-crash-workspace",
            "workspace_path": "C:/p2-crash-workspace",
        }),
    )
}

fn seqs(events: &[Event]) -> Vec<u64> {
    events.iter().map(|event| event.seq).collect()
}

fn contiguous(len: usize) -> Vec<u64> {
    (1..=len as u64).collect()
}

fn truncate_file(path: &Path, len: u64) {
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|err| panic!("open {} for truncation: {err}", path.display()));
    file.set_len(len)
        .unwrap_or_else(|err| panic!("truncate {}: {err}", path.display()));
    file.sync_all().expect("sync truncated file");
}

fn remove_if_exists(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => panic!("remove {}: {err}", path.display()),
    }
}

fn event_file_for(paths: &SessionPaths, wanted: u64) -> PathBuf {
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(paths.events_dir()).expect("read events directory") {
        let entry = entry.expect("read events directory entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some((seq, _)) = witcode_core::session::paths::parse_event_file_name(&name) {
            if seq == wanted {
                candidates.push(entry.path());
            }
        }
    }
    assert_eq!(
        candidates.len(),
        1,
        "expected exactly one event file for seq {wanted}, found {candidates:?}"
    );
    candidates.pop().expect("event file")
}

/// Reads the SQLite index directly to prove it matches the event files.
fn sqlite_event_count(root: &Path, session_id: &str) -> u64 {
    let conn = rusqlite::Connection::open(root.join("witcode.db")).expect("open SQLite index");
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM events WHERE session_id = ?1",
            rusqlite::params![session_id],
            |row| row.get(0),
        )
        .expect("count indexed events");
    u64::try_from(count).expect("non-negative event count")
}

// ---------------------------------------------------------------------------
// crash writer child mode
// ---------------------------------------------------------------------------

struct WriterOptions {
    root: PathBuf,
    session_id: String,
    count: u64,
    pause_ms: u64,
}

fn parse_writer_options(args: impl Iterator<Item = String>) -> Result<WriterOptions, String> {
    let mut root = None;
    let mut session_id = None;
    let mut count = None;
    let mut pause_ms = Some(0u64);
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => {
                root = Some(PathBuf::from(args.next().ok_or("--root requires a value")?));
            }
            "--session" => {
                session_id = Some(args.next().ok_or("--session requires a value")?);
            }
            "--count" => {
                let value = args.next().ok_or("--count requires a value")?;
                count = Some(
                    value
                        .parse::<u64>()
                        .map_err(|err| format!("invalid --count {value:?}: {err}"))?,
                );
            }
            "--pause-ms" => {
                let value = args.next().ok_or("--pause-ms requires a value")?;
                pause_ms = Some(
                    value
                        .parse::<u64>()
                        .map_err(|err| format!("invalid --pause-ms {value:?}: {err}"))?,
                );
            }
            _ => {}
        }
    }

    Ok(WriterOptions {
        root: root.ok_or("missing --root")?,
        session_id: session_id.ok_or("missing --session")?,
        count: count.ok_or("missing --count")?,
        pause_ms: pause_ms.unwrap_or(0),
    })
}

fn run_writer(options: &WriterOptions) -> ! {
    let store = match SessionStore::open(&options.root) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("writer: cannot open store: {err}");
            std::process::exit(2);
        }
    };

    for n in 0..options.count {
        let stored = match store.append(message(&options.session_id, n)) {
            Ok(stored) => stored,
            Err(err) => {
                eprintln!("writer: append n={n} failed: {err}");
                std::process::exit(2);
            }
        };
        let mut stdout = std::io::stdout().lock();
        if let Err(err) = writeln!(stdout, "ACK {} {}", stored.seq, n) {
            eprintln!("writer: cannot write ACK: {err}");
            std::process::exit(2);
        }
        if let Err(err) = stdout.flush() {
            eprintln!("writer: cannot flush ACK: {err}");
            std::process::exit(2);
        }
        drop(stdout);

        if options.pause_ms > 0 {
            thread::sleep(Duration::from_millis(options.pause_ms));
        }
    }

    std::process::exit(0);
}

/// 子进程入口。父进程运行时该测试体立即返回；仅当 `WITCODE_P2_CRASH_CHILD=1`
/// 时进入持续写入模式，直到被杀或写完 `--count`。
#[test]
fn writer_child_entry() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let options = match parse_writer_options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("writer: bad arguments: {err}");
            std::process::exit(2);
        }
    };
    run_writer(&options);
}

// ---------------------------------------------------------------------------
// scenario 1: kill during append
// ---------------------------------------------------------------------------

fn spawn_writer(root: &Path, session_id: &str, count: u64, pause_ms: u64) -> Child {
    let exe = std::env::current_exe().expect("current test executable path");
    Command::new(exe)
        .arg("--exact")
        .arg(CHILD_TEST_NAME)
        .arg("--nocapture")
        .arg("--")
        .arg("--root")
        .arg(root)
        .arg("--session")
        .arg(session_id)
        .arg("--count")
        .arg(count.to_string())
        .arg("--pause-ms")
        .arg(pause_ms.to_string())
        .env(CHILD_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn crash writer child")
}

#[test]
fn kill_during_append_keeps_all_acknowledged_events() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    create_session(&store, SESSION_ID);
    store
        .append(session_created(SESSION_ID))
        .expect("append session/created");
    drop(store);

    let mut child = spawn_writer(dir.path(), SESSION_ID, WRITER_COUNT, 1);
    let stdout = child.stdout.take().expect("child stdout");
    let (progress_tx, progress_rx) = mpsc::channel::<()>();
    let reader = thread::spawn(move || {
        let mut acks = Vec::new();
        for line in BufReader::new(stdout).lines() {
            let line = match line {
                Ok(line) => line,
                Err(_) => break,
            };
            let Some(rest) = line.strip_prefix("ACK ") else {
                continue;
            };
            let mut parts = rest.split_whitespace();
            if let (Some(seq), Some(n)) = (parts.next(), parts.next()) {
                if let (Ok(seq), Ok(n)) = (seq.parse::<u64>(), n.parse::<u64>()) {
                    acks.push((seq, n));
                    if progress_tx.send(()).is_err() {
                        break;
                    }
                }
            }
        }
        acks
    });

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut received = 0usize;
    while received < MIN_ACKS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match progress_rx.recv_timeout(remaining) {
            Ok(()) => received += 1,
            Err(_) => break,
        }
    }

    let _ = child.kill();
    let status = child.wait().expect("wait for killed writer");
    let acks = reader.join().expect("join ACK reader");

    if received < MIN_ACKS {
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        panic!(
            "writer produced {received}/{MIN_ACKS} required ACKs before timeout \
             (status {status:?}); stderr:\n{stderr}"
        );
    }

    let acked = acks.len();
    assert!(
        (acked as u64) < WRITER_COUNT,
        "writer finished all {WRITER_COUNT} appends before being killed"
    );

    let reopened = open_store(dir.path());
    let events = reopened.read_all(SESSION_ID).expect("read recovered log");

    assert!(
        events.len() > acked,
        "recovered {} events, but {acked} appends were acknowledged (+1 session/created)",
        events.len()
    );
    assert_eq!(events[0].kind, "session/created");
    assert_eq!(
        seqs(&events),
        contiguous(events.len()),
        "recovered log must have contiguous seq starting at 1"
    );

    let mut acked_seqs = HashSet::new();
    for (seq, n) in &acks {
        assert!(acked_seqs.insert(*seq), "ACK seq {seq} was reported twice");
        let index = usize::try_from(*seq - 1).expect("seq fits usize");
        let event = events
            .get(index)
            .unwrap_or_else(|| panic!("acknowledged seq {seq} is missing after recovery"));
        assert_eq!(event.payload["marker"], json!(MARKER));
        assert_eq!(event.payload["n"].as_u64(), Some(*n));
    }

    // Recovery must also leave the store writable with the next free seq.
    let next = reopened
        .append(message(SESSION_ID, u64::MAX))
        .expect("append after recovery");
    assert_eq!(next.seq, events.len() as u64 + 1);
}

// ---------------------------------------------------------------------------
// scenario 2: truncated JSONL mirror
// ---------------------------------------------------------------------------

#[test]
fn truncated_jsonl_falls_back_to_event_files_and_rebuilds_index() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    create_session(&store, SESSION_ID);
    store
        .append(session_created(SESSION_ID))
        .expect("append session/created");
    for n in 0..64 {
        store
            .append(message(SESSION_ID, n))
            .expect("append message");
    }
    drop(store);

    let paths = SessionPaths::new(dir.path(), SESSION_ID);
    let jsonl_len = std::fs::metadata(paths.events_jsonl())
        .expect("stat events.jsonl")
        .len();
    assert!(jsonl_len > 100, "fixture JSONL unexpectedly small");
    // Cut the last line in the middle: JSONL is now unusable as a fast mirror.
    truncate_file(&paths.events_jsonl(), jsonl_len - 37);

    let reopened = open_store(dir.path());
    let events = reopened
        .read_all(SESSION_ID)
        .expect("read after truncation");
    assert_eq!(events.len(), 65);
    assert_eq!(seqs(&events), contiguous(65));
    for (index, event) in events.iter().enumerate().skip(1) {
        assert_eq!(
            event.payload["n"].as_u64(),
            Some(index as u64 - 1),
            "event seq {} has the wrong payload",
            event.seq
        );
    }

    let rebuilt = reopened.rebuild_index(SESSION_ID).expect("rebuild index");
    assert_eq!(rebuilt, 65);
    assert_eq!(sqlite_event_count(dir.path(), SESSION_ID), 65);

    let rewritten = std::fs::read_to_string(paths.events_jsonl()).expect("read rebuilt JSONL");
    assert_eq!(rewritten.lines().count(), 65);
    assert_eq!(
        reopened.read_all(SESSION_ID).expect("read after rebuild"),
        events
    );
}

// ---------------------------------------------------------------------------
// scenario 3: deleted SQLite index
// ---------------------------------------------------------------------------

#[test]
fn deleted_sqlite_index_is_rebuilt_from_event_files() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    create_session(&store, SESSION_ID);
    store
        .append(session_created(SESSION_ID))
        .expect("append session/created");
    for n in 0..40 {
        store
            .append(message(SESSION_ID, n))
            .expect("append message");
    }
    let before = store.read_all(SESSION_ID).expect("read before deletion");
    assert_eq!(before.len(), 41);
    drop(store);

    for suffix in ["", "-wal", "-shm"] {
        remove_if_exists(&dir.path().join(format!("witcode.db{suffix}")));
    }
    assert!(!dir.path().join("witcode.db").exists());

    let reopened = open_store(dir.path());
    assert!(
        reopened.list_sessions().expect("list sessions").is_empty(),
        "a fresh index must start empty"
    );
    let from_files = reopened.read_all(SESSION_ID).expect("read from files");
    assert_eq!(from_files, before);
    assert_eq!(seqs(&from_files), contiguous(41));

    let rebuilt = reopened
        .rebuild_index(SESSION_ID)
        .expect("rebuild deleted index");
    assert_eq!(rebuilt, 41);
    assert_eq!(sqlite_event_count(dir.path(), SESSION_ID), 41);
    assert_eq!(reopened.list_sessions().expect("list sessions").len(), 1);

    let after = reopened.read_all(SESSION_ID).expect("read after rebuild");
    assert_eq!(after, before);
    assert_eq!(seqs(&after), contiguous(41));
}

// ---------------------------------------------------------------------------
// scenario 4: corrupt event file
// ---------------------------------------------------------------------------

#[test]
fn corrupt_event_file_is_skipped_with_warning() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(dir.path());
    create_session(&store, SESSION_ID);
    store
        .append(session_created(SESSION_ID))
        .expect("append session/created");
    for n in 0..12 {
        store
            .append(message(SESSION_ID, n))
            .expect("append message");
    }
    drop(store);

    let paths = SessionPaths::new(dir.path(), SESSION_ID);
    let corrupt_seq = 6;
    let corrupt_path = event_file_for(&paths, corrupt_seq);
    std::fs::write(&corrupt_path, b"{ this is not json").expect("corrupt event file");
    // Force the slow path: the JSONL mirror no longer matches the event files.
    truncate_file(&paths.events_jsonl(), 0);

    let reopened = open_store(dir.path());
    let events = reopened.read_all(SESSION_ID).expect("read corrupt log");
    assert_eq!(events.len(), 13, "placeholder keeps the sequence complete");
    assert_eq!(seqs(&events), contiguous(13));
    assert_eq!(events[5].seq, corrupt_seq);
    assert_eq!(events[5].kind, "store/corrupted");
    assert_eq!(events[5].domain, witcode_core::events::EventDomain::Agent);

    for (index, event) in events.iter().enumerate().skip(6) {
        assert_eq!(event.seq, index as u64 + 1);
        assert_eq!(event.payload["n"].as_u64(), Some(index as u64 - 1));
    }

    let warnings = reopened.take_warnings();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.seq == Some(corrupt_seq)
                && warning.path.as_deref() == Some(corrupt_path.as_path())),
        "expected a corruption warning for seq {corrupt_seq}, got {warnings:?}"
    );
    // The placeholder is in-memory only; the corrupt source file stays untouched.
    assert_eq!(
        std::fs::read(&corrupt_path).expect("read corrupt source"),
        b"{ this is not json"
    );

    let rebuilt = reopened
        .rebuild_index(SESSION_ID)
        .expect("rebuild with corrupt event file");
    assert_eq!(rebuilt, 12);
    assert_eq!(sqlite_event_count(dir.path(), SESSION_ID), 12);
}

// ---------------------------------------------------------------------------
// scenario 5: concurrent appends
// ---------------------------------------------------------------------------

#[test]
fn concurrent_appends_have_unique_contiguous_seq() {
    let dir = TempDir::new().expect("temp dir");
    let store = Arc::new(open_store(dir.path()));
    create_session(&store, SESSION_ID);
    store
        .append(session_created(SESSION_ID))
        .expect("append session/created");

    let mut handles = Vec::new();
    for worker in 0..2u64 {
        let store = Arc::clone(&store);
        handles.push(thread::spawn(move || {
            let mut assigned = Vec::new();
            for n in 0..100u64 {
                let payload = json!({"marker": MARKER, "worker": worker, "n": n});
                let stored = store
                    .append(event(SESSION_ID, "message/user", payload))
                    .expect("concurrent append");
                assigned.push(stored.seq);
            }
            assigned
        }));
    }

    let mut assigned: Vec<u64> = handles
        .into_iter()
        .flat_map(|handle| handle.join().expect("join append worker"))
        .collect();
    assigned.sort_unstable();
    assert_eq!(assigned, (2..=201).collect::<Vec<_>>());

    let events = store.read_all(SESSION_ID).expect("read concurrent log");
    assert_eq!(events.len(), 201);
    assert_eq!(seqs(&events), contiguous(201));
    assert_eq!(sqlite_event_count(dir.path(), SESSION_ID), 201);

    let mut payloads = HashSet::new();
    for event in &events {
        if event.seq == 1 {
            continue;
        }
        let worker = event.payload["worker"].as_u64().expect("worker field");
        let n = event.payload["n"].as_u64().expect("n field");
        assert!(
            payloads.insert((worker, n)),
            "duplicate payload ({worker}, {n})"
        );
    }
    assert_eq!(payloads.len(), 200);
}

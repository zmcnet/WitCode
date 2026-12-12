//! One PTY-backed shell session.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};

use super::ring::RingBuffer;
use super::{ShellChunk, ShellError, ShellFlavor, DEFAULT_MAX_OUTPUT_BYTES};

/// Lower bound for a caller-provided output cap.
pub(crate) const MIN_MAX_OUTPUT_BYTES: usize = 512;

/// Hard cap for a single `shell_recall` read.
const RECALL_MAX_BYTES: usize = 1024 * 1024;

/// Silence required after the last output before a command is considered idle.
///
/// Kept comfortably above terminal repaint/ConPTY scheduling gaps so a busy
/// machine does not make one command look finished mid-stream.
const IDLE_GRACE_MS: u64 = 500;

/// How long to wait for the first byte before treating a command as silent.
const NO_OUTPUT_GRACE_MS: u64 = 5_000;

/// Grace period for the reader thread to drain output after the child exits.
const EXIT_DRAIN_MS: u64 = 150;

/// Polling interval while waiting for output.
const POLL_MS: u64 = 50;

/// Resolved default shell executable and flags.
pub(crate) struct ShellSpec {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) flavor: ShellFlavor,
}

/// Timeout/output policy for one shell operation.
pub(crate) struct OperationOptions {
    pub(crate) timeout: Duration,
    pub(crate) max_output_bytes: usize,
}

/// A live (or recently exited) shell process plus its output buffers.
pub(crate) struct ShellSession {
    pub(crate) id: String,
    artifacts_dir: PathBuf,
    io: Arc<IoShared>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Mutex<ChildState>,
    /// Kept alive so the controlling PTY side is not dropped while readers
    /// and writers still reference it.
    _master: Mutex<Box<dyn MasterPty + Send>>,
    /// Serializes `exec`/`write_stdin` so two callers cannot interleave
    /// commands and artifact windows on one terminal.
    op_lock: Mutex<()>,
    artifact_seq: AtomicU64,
    /// Set once the shell has demonstrably echoed typed input. Until then a
    /// quiet period may just be shell startup, not command completion.
    ready: AtomicBool,
}

struct ChildState {
    child: Box<dyn Child + Send + Sync>,
    exited: bool,
    exit_code: Option<i32>,
}

struct ArtifactSink {
    file: File,
}

struct IoState {
    ring: RingBuffer,
    sink: Option<ArtifactSink>,
    last_artifact: Option<PathBuf>,
    artifact_error: Option<String>,
    closed: bool,
    last_activity: Instant,
}

struct IoShared {
    io: Mutex<IoState>,
    cv: Condvar,
}

impl IoShared {
    fn new() -> Self {
        Self {
            io: Mutex::new(IoState {
                ring: RingBuffer::new(),
                sink: None,
                last_artifact: None,
                artifact_error: None,
                closed: false,
                last_activity: Instant::now(),
            }),
            cv: Condvar::new(),
        }
    }
}

struct WaitOutcome {
    total_bytes: u64,
    timed_out: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn wait_on<'a, T>(cv: &Condvar, guard: MutexGuard<'a, T>, timeout: Duration) -> MutexGuard<'a, T> {
    match cv.wait_timeout(guard, timeout) {
        Ok((guard, _)) => guard,
        Err(poisoned) => poisoned.into_inner().0,
    }
}

fn poll_child(state: &Mutex<ChildState>) -> Option<i32> {
    let mut child = lock(state);
    if child.exited {
        return child.exit_code;
    }
    match child.child.try_wait() {
        Ok(Some(status)) => {
            child.exited = true;
            child.exit_code = Some(status.exit_code() as i32);
            child.exit_code
        }
        Ok(None) => None,
        Err(_) => {
            // A broken wait handle means the session can no longer be
            // supervised; treat it as exited instead of hanging forever.
            child.exited = true;
            None
        }
    }
}

/// Detects ConPTY cursor-position requests (`ESC[6n`) that arrive split
/// across reads. The terminal emulator (us) must answer them or ConPTY
/// stalls before starting the shell.
#[cfg(windows)]
#[derive(Default)]
struct CursorQueryDetector {
    carry: Vec<u8>,
}

#[cfg(windows)]
impl CursorQueryDetector {
    const PATTERN: &'static [u8] = b"\x1b[6n";

    fn scan(&mut self, chunk: &[u8]) -> usize {
        let mut data = Vec::with_capacity(self.carry.len() + chunk.len());
        data.extend_from_slice(&self.carry);
        data.extend_from_slice(chunk);

        let mut count = 0;
        let mut index = 0;
        while index + Self::PATTERN.len() <= data.len() {
            if &data[index..index + Self::PATTERN.len()] == Self::PATTERN {
                count += 1;
                index += Self::PATTERN.len();
            } else {
                index += 1;
            }
        }

        let keep = (Self::PATTERN.len() - 1).min(data.len());
        self.carry.clear();
        self.carry.extend_from_slice(&data[data.len() - keep..]);
        count
    }
}

fn reader_loop(
    mut reader: Box<dyn Read + Send>,
    shared: Arc<IoShared>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
) {
    #[cfg(windows)]
    let mut cursor_queries = CursorQueryDetector::default();
    #[cfg(not(windows))]
    drop(writer);

    let mut buf = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                {
                    let mut io = lock(&shared.io);
                    io.ring.push(chunk);
                    if let Some(sink) = io.sink.as_mut() {
                        if let Err(err) = sink.file.write_all(chunk) {
                            io.artifact_error = Some(err.to_string());
                            io.sink = None;
                        }
                    }
                    io.last_activity = Instant::now();
                }
                shared.cv.notify_all();

                #[cfg(windows)]
                {
                    let queries = cursor_queries.scan(chunk);
                    for _ in 0..queries {
                        let mut writer = lock(&writer);
                        let _ = writer.write_all(b"\x1b[1;1R");
                        let _ = writer.flush();
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    {
        let mut io = lock(&shared.io);
        io.closed = true;
    }
    shared.cv.notify_all();
}

impl ShellSession {
    pub(crate) fn spawn(
        id: String,
        artifacts_dir: PathBuf,
        workspace_root: &Path,
        spec: &ShellSpec,
    ) -> Result<Self, ShellError> {
        let pty_system = portable_pty::native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| ShellError::Pty {
                reason: err.to_string(),
            })?;

        let mut command = CommandBuilder::new(&spec.program);
        command.args(spec.args.iter());
        command.cwd(workspace_root);
        #[cfg(unix)]
        {
            // The manager inherits the parent environment but never injects
            // credentials; TERM is only supplied when it is missing.
            if std::env::var_os("TERM").is_none() {
                command.env("TERM", "xterm-256color");
            }
        }

        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|err| ShellError::Spawn {
                program: spec.program.display().to_string(),
                reason: err.to_string(),
            })?;
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| ShellError::Pty {
                reason: err.to_string(),
            })?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer().map_err(|err| {
            ShellError::Pty {
                reason: err.to_string(),
            }
        })?));
        let master = pair.master;

        let shared = Arc::new(IoShared::new());
        let thread_shared = Arc::clone(&shared);
        let thread_writer = Arc::clone(&writer);
        thread::Builder::new()
            .name(format!("witcode-shell-{id}"))
            .spawn(move || reader_loop(reader, thread_shared, thread_writer))
            .map_err(|err| {
                let _ = child.kill();
                ShellError::Thread {
                    reason: err.to_string(),
                }
            })?;

        Ok(Self {
            id,
            artifacts_dir,
            io: shared,
            writer,
            child: Mutex::new(ChildState {
                child,
                exited: false,
                exit_code: None,
            }),
            _master: Mutex::new(master),
            op_lock: Mutex::new(()),
            artifact_seq: AtomicU64::new(0),
            ready: AtomicBool::new(false),
        })
    }

    /// True once the shell process exited or its terminal closed.
    pub(crate) fn has_exited(&self) -> bool {
        let _ = poll_child(&self.child);
        let exited = lock(&self.child).exited;
        exited || lock(&self.io.io).closed
    }

    fn ensure_alive(&self) -> Result<(), ShellError> {
        if self.has_exited() {
            return Err(ShellError::SessionExited {
                session_id: self.id.clone(),
            });
        }
        Ok(())
    }

    fn exit_code(&self) -> Option<i32> {
        let _ = poll_child(&self.child);
        lock(&self.child).exit_code
    }

    pub(crate) fn exec(
        &self,
        command: &str,
        options: OperationOptions,
    ) -> Result<ShellChunk, ShellError> {
        let (line, echo_marker) = command_line(command)?;
        let _operation = lock(&self.op_lock);
        self.ensure_alive()?;
        let (artifact, cursor) = self.begin_operation()?;
        self.write_bytes(line.as_bytes())?;
        let outcome = self.wait_for_output(cursor, options.timeout, Some(&echo_marker));
        self.finish_operation(&artifact, cursor, outcome, options.max_output_bytes)
    }

    pub(crate) fn write_stdin(
        &self,
        data: &str,
        options: OperationOptions,
    ) -> Result<ShellChunk, ShellError> {
        if data.is_empty() {
            return Err(ShellError::InvalidInput {
                reason: "write_stdin data must not be empty".to_string(),
            });
        }
        let echo_marker: Vec<u8> = data.trim_end_matches(['\r', '\n']).as_bytes().to_vec();
        let _operation = lock(&self.op_lock);
        self.ensure_alive()?;
        let (artifact, cursor) = self.begin_operation()?;
        self.write_bytes(data.as_bytes())?;
        let outcome = self.wait_for_output(cursor, options.timeout, Some(&echo_marker));
        self.finish_operation(&artifact, cursor, outcome, options.max_output_bytes)
    }

    pub(crate) fn recall(&self, offset: u64, len: usize) -> Result<ShellChunk, ShellError> {
        let path = {
            let io = lock(&self.io.io);
            io.last_artifact.clone()
        }
        .ok_or_else(|| ShellError::NoArtifact {
            session_id: self.id.clone(),
        })?;

        let file_len = std::fs::metadata(&path)
            .map_err(|err| ShellError::artifact(&path, &err))?
            .len();
        let requested = len.min(RECALL_MAX_BYTES);
        let available = file_len.saturating_sub(offset);
        let to_read = (requested as u64).min(available) as usize;
        let bytes = self.read_range(&path, offset, to_read)?;

        Ok(ShellChunk {
            session_id: self.id.clone(),
            text: String::from_utf8_lossy(&bytes).into_owned(),
            // Only the 1 MiB read cap counts as truncation; asking for more
            // bytes than the artifact currently holds returns everything.
            truncated: requested < len && available > to_read as u64,
            total_bytes: file_len,
            artifact_ref: Some(path.display().to_string()),
            exit_code: self.exit_code(),
            timed_out: false,
        })
    }

    /// Terminates the shell. Idempotent; returns the exit code when known.
    pub(crate) fn kill(&self) -> Result<Option<i32>, ShellError> {
        let code = {
            let mut child = lock(&self.child);
            if child.exited {
                child.exit_code
            } else {
                let _ = child.child.kill();
                let mut code = None;
                for _ in 0..25 {
                    match child.child.try_wait() {
                        Ok(Some(status)) => {
                            code = Some(status.exit_code() as i32);
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(10)),
                        Err(_) => break,
                    }
                }
                child.exited = true;
                child.exit_code = child.exit_code.or(code);
                child.exit_code
            }
        };

        {
            let mut io = lock(&self.io.io);
            io.closed = true;
            io.sink = None;
        }
        self.io.cv.notify_all();
        Ok(code)
    }

    /// Best-effort teardown used when the manager is dropped.
    pub(crate) fn terminate(&self) {
        {
            let mut child = lock(&self.child);
            if !child.exited {
                let _ = child.child.kill();
                child.exited = true;
            }
        }
        {
            let mut io = lock(&self.io.io);
            io.closed = true;
            io.sink = None;
        }
        self.io.cv.notify_all();
    }

    fn create_artifact(&self) -> Result<(PathBuf, File), ShellError> {
        std::fs::create_dir_all(&self.artifacts_dir)
            .map_err(|err| ShellError::artifact(&self.artifacts_dir, &err))?;

        let safe_id = sanitize_session_id(&self.id);
        for _ in 0..128 {
            let seq = self.artifact_seq.fetch_add(1, Ordering::Relaxed) + 1;
            let path = self
                .artifacts_dir
                .join(format!("shell-{safe_id}-{seq}.log"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((path, file)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(ShellError::artifact(&path, &err)),
            }
        }

        Err(ShellError::ArtifactIo {
            path: self.artifacts_dir.display().to_string(),
            reason: "could not allocate a unique artifact name".to_string(),
        })
    }

    fn begin_operation(&self) -> Result<(PathBuf, u64), ShellError> {
        let (path, file) = self.create_artifact()?;
        let mut io = lock(&self.io.io);
        io.sink = Some(ArtifactSink { file });
        io.last_artifact = Some(path.clone());
        io.artifact_error = None;
        io.last_activity = Instant::now();
        let cursor = io.ring.total_bytes();
        Ok((path, cursor))
    }

    fn write_bytes(&self, bytes: &[u8]) -> Result<(), ShellError> {
        let mut writer = lock(&self.writer);
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(|err| ShellError::Write {
                session_id: self.id.clone(),
                reason: err.to_string(),
            })
    }

    fn wait_for_output(
        &self,
        cursor: u64,
        timeout: Duration,
        echo_marker: Option<&[u8]>,
    ) -> WaitOutcome {
        let started = Instant::now();
        let deadline = started + timeout;
        let mut exit_seen: Option<Instant> = None;

        let (total_bytes, timed_out) = loop {
            let _ = poll_child(&self.child);
            let exited = lock(&self.child).exited;
            let (delta, closed, last_activity) = {
                let io = lock(&self.io.io);
                (
                    io.ring.total_bytes().saturating_sub(cursor),
                    io.closed,
                    io.last_activity,
                )
            };
            let ready = self.ready.load(Ordering::Relaxed);
            let echoed = if ready {
                true
            } else if let Some(marker) = echo_marker {
                if marker.is_empty() {
                    true
                } else {
                    let io = lock(&self.io.io);
                    io.ring
                        .read_since(cursor)
                        .map(|bytes| contains_marker(&bytes, marker))
                        .unwrap_or(false)
                }
            } else {
                true
            };
            if echoed && !ready {
                self.ready.store(true, Ordering::Relaxed);
            }
            let now = Instant::now();

            if closed {
                break (delta, false);
            }
            if exited {
                let seen = *exit_seen.get_or_insert(now);
                if now.duration_since(seen) >= Duration::from_millis(EXIT_DRAIN_MS) {
                    break (delta, false);
                }
            }
            if now >= deadline {
                break (delta, true);
            }
            if delta > 0 {
                // Before the shell echoes typed input we may only be seeing
                // startup banners; do not mistake their silence for command
                // completion.
                let grace = if echoed {
                    IDLE_GRACE_MS
                } else {
                    NO_OUTPUT_GRACE_MS
                };
                if now.duration_since(last_activity) >= Duration::from_millis(grace) {
                    break (delta, false);
                }
            } else if now.duration_since(started) >= Duration::from_millis(NO_OUTPUT_GRACE_MS) {
                break (delta, false);
            }

            let io_guard = lock(&self.io.io);
            let _guard = wait_on(&self.io.cv, io_guard, Duration::from_millis(POLL_MS));
        };

        let _ = poll_child(&self.child);
        WaitOutcome {
            total_bytes,
            timed_out,
        }
    }

    fn finish_operation(
        &self,
        artifact: &Path,
        cursor: u64,
        outcome: WaitOutcome,
        max_output_bytes: usize,
    ) -> Result<ShellChunk, ShellError> {
        let cap = max_output_bytes.clamp(MIN_MAX_OUTPUT_BYTES, DEFAULT_MAX_OUTPUT_BYTES);
        let total = outcome.total_bytes;
        let artifact_ref = artifact.display().to_string();

        let (artifact_error, window) = {
            let io = lock(&self.io.io);
            (io.artifact_error.clone(), io.ring.read_since(cursor))
        };
        if let Some(reason) = artifact_error {
            return Err(ShellError::ArtifactIo {
                path: artifact_ref,
                reason,
            });
        }

        let mut truncated = false;
        let text = if total == 0 {
            String::new()
        } else if total <= cap as u64 {
            let mut bytes = match window {
                Some(bytes) => bytes,
                None => self.read_range(artifact, 0, total as usize)?,
            };
            bytes.truncate(total as usize);
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            let head_len = cap / 2;
            let tail_len = cap - head_len;
            let head = self.read_range(artifact, 0, head_len.min(total as usize))?;
            let tail_offset = total.saturating_sub(tail_len as u64);
            let tail = self.read_range(artifact, tail_offset, (total - tail_offset) as usize)?;
            let omitted = total.saturating_sub((head.len() + tail.len()) as u64);
            truncated = omitted > 0;
            format!(
                "{}\n\n--- [witcode shell: {omitted} of {total} bytes omitted; full output: {artifact_ref}] ---\n\n{}",
                String::from_utf8_lossy(&head),
                String::from_utf8_lossy(&tail),
            )
        };

        Ok(ShellChunk {
            session_id: self.id.clone(),
            text,
            truncated,
            total_bytes: total,
            artifact_ref: Some(artifact_ref),
            exit_code: self.exit_code(),
            timed_out: outcome.timed_out,
        })
    }

    fn read_range(&self, path: &Path, offset: u64, len: usize) -> Result<Vec<u8>, ShellError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut file = File::open(path).map_err(|err| ShellError::artifact(path, &err))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|err| ShellError::artifact(path, &err))?;

        let mut buf = Vec::with_capacity(len.min(64 * 1024));
        file.take(len as u64)
            .read_to_end(&mut buf)
            .map_err(|err| ShellError::artifact(path, &err))?;
        Ok(buf)
    }
}

fn command_line(command: &str) -> Result<(String, Vec<u8>), ShellError> {
    let trimmed = command.trim_end_matches(['\r', '\n']);
    if trimmed.trim().is_empty() {
        return Err(ShellError::InvalidInput {
            reason: "command must not be empty".to_string(),
        });
    }

    #[cfg(windows)]
    const ENTER: char = '\r';
    #[cfg(not(windows))]
    const ENTER: char = '\n';

    Ok((format!("{trimmed}{ENTER}"), trimmed.as_bytes().to_vec()))
}

/// Returns whether `marker` appears in terminal output after removing ANSI
/// escape sequences and carriage returns. Shells (notably PowerShell with
/// PSReadLine) colour the echoed command, so a raw byte search would miss it.
fn contains_marker(bytes: &[u8], marker: &[u8]) -> bool {
    if marker.is_empty() {
        return true;
    }
    let plain = strip_terminal_noise(bytes);
    plain.windows(marker.len()).any(|window| window == marker)
}

fn strip_terminal_noise(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            0x1b => {
                index += 1;
                if index >= bytes.len() {
                    break;
                }
                match bytes[index] {
                    b'[' => {
                        index += 1;
                        while index < bytes.len() {
                            let byte = bytes[index];
                            index += 1;
                            if (0x40..=0x7e).contains(&byte) {
                                break;
                            }
                        }
                    }
                    b']' | b'P' => {
                        index += 1;
                        while index < bytes.len() {
                            if bytes[index] == 0x07 {
                                index += 1;
                                break;
                            }
                            if bytes[index] == 0x1b
                                && index + 1 < bytes.len()
                                && bytes[index + 1] == b'\\'
                            {
                                index += 2;
                                break;
                            }
                            index += 1;
                        }
                    }
                    _ => index += 1,
                }
            }
            b'\r' => index += 1,
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    out
}

fn sanitize_session_id(id: &str) -> String {
    let mut safe = String::with_capacity(id.len().min(64));
    for ch in id.chars().take(64) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            safe.push(ch);
        } else {
            safe.push('_');
        }
    }
    if safe.is_empty() {
        "session".to_string()
    } else {
        safe
    }
}

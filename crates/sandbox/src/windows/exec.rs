//! Windows confined process execution with output capture.
//!
//! [`ExecutionWorld`](crate::ExecutionWorld) spawns with
//! `std::process::Command`, which cannot attach a restricted token or an
//! AppContainer. This module is the Windows spawn path for the Windows
//! provider: it re-validates through [`WindowsSandboxProvider::confine`], then
//! calls `CreateProcessAsUserW` (restricted token) or `CreateProcessW`
//! (AppContainer). It never falls back to an unrestricted host spawn for
//! confined modes.
//!
//! Output is redirected to per-run files under the sandbox data directory
//! instead of anonymous pipes, avoiding extra Win32 feature gates. Files are
//! removed after the run and output is truncated with the same head/tail policy
//! as [`crate::ExecutionWorld`].

use std::ffi::c_void;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use windows_sys::Win32::Foundation::SetHandleInformation;
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Security::SECURITY_CAPABILITIES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, CREATE_ALWAYS, FILE_ATTRIBUTE_TEMPORARY, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    STARTUPINFOW,
};

use super::appcontainer;
use super::handle::OwnedHandle;
use super::sid::{self, Sid};
use super::token::RestrictedToken;
use super::{Mechanism, WindowsSandboxProvider};
use crate::error::SandboxError;
use crate::execution::{ExecOutcome, DEFAULT_MAX_OUTPUT_BYTES};
use crate::provider::{capability_check, effective_degraded_reasons, SandboxProvider};
use crate::streaming::{SandboxChild, SandboxStderr, SandboxStdin, SandboxStdout};
use crate::types::{ConfinedArgv, SandboxMode, SandboxPolicy};

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

const TRUNCATION_PREFIX: &str = "\n[... ";
const TRUNCATION_SUFFIX: &str = " bytes truncated ...]\n";

/// Runs `argv` under `policy` using the Windows confinement mechanism.
///
/// `provider` must be the same instance used by the caller (it records which
/// mechanism was prepared for each workspace). This is a convenience wrapper
/// that confines exactly once and then delegates to
/// [`execute_confined_with_provider`].
pub fn execute_with_provider(
    provider: &WindowsSandboxProvider,
    argv: &[String],
    policy: &SandboxPolicy,
    cwd: &Path,
    timeout: Duration,
) -> Result<ExecOutcome, SandboxError> {
    if argv.is_empty() {
        return Err(SandboxError::PolicyViolation {
            reason: "command argv must not be empty".to_string(),
        });
    }
    if policy.mode == SandboxMode::DangerFullAccess {
        return run_host(argv, cwd, timeout);
    }

    capability_check(provider.capabilities(), policy)?;
    let confined = provider.confine(argv, policy, cwd)?;
    execute_confined_with_provider(provider, &confined, policy, cwd, timeout)
}

/// Spawns an already-confined argv through the Windows provider.
///
/// This is the implementation behind `SandboxProvider::execute_confined`; it
/// never calls `confine` again. The provider must have prepared the workspace
/// in the preceding `confine` call, otherwise it fails closed instead of
/// spawning through the host API.
pub(crate) fn execute_confined_with_provider(
    provider: &WindowsSandboxProvider,
    confined: &ConfinedArgv,
    policy: &SandboxPolicy,
    cwd: &Path,
    timeout: Duration,
) -> Result<ExecOutcome, SandboxError> {
    if confined.argv.is_empty() {
        return Err(SandboxError::PolicyViolation {
            reason: "confined argv must not be empty".to_string(),
        });
    }
    if policy.mode == SandboxMode::DangerFullAccess {
        return run_host(&confined.argv, cwd, timeout);
    }
    let degraded_reasons =
        effective_degraded_reasons(provider.capabilities(), policy, confined.enforcement);

    let canonical_workspace = std::fs::canonicalize(&policy.workspace_root).map_err(|error| {
        SandboxError::PolicyViolation {
            reason: format!(
                "workspace_root {} cannot be canonicalized: {error}",
                policy.workspace_root.display()
            ),
        }
    })?;
    let canonical_cwd =
        std::fs::canonicalize(cwd).map_err(|error| SandboxError::PolicyViolation {
            reason: format!("cwd {} cannot be canonicalized: {error}", cwd.display()),
        })?;
    // `cmd.exe` and some tools reject verbatim (`\\?\`) current directories.
    let spawn_cwd = PathBuf::from(sid::display_path(&canonical_cwd));
    let Some((mechanism, prepared_mode)) = provider.prepared_for(&canonical_workspace) else {
        return Err(SandboxError::Unavailable {
            policy: policy.mode,
            reasons: vec![
                "Windows sandbox was not prepared by a preceding confine() call".to_string(),
            ],
        });
    };
    if prepared_mode != policy.mode {
        return Err(SandboxError::PolicyViolation {
            reason: format!(
                "Windows sandbox was prepared for {prepared_mode}, not {}",
                policy.mode
            ),
        });
    }

    let run_id = unique_run_id();
    let run_dir = provider.data_dir().join("runs");
    std::fs::create_dir_all(&run_dir).map_err(SandboxError::Io)?;
    let stdout_path = run_dir.join(format!("{run_id}.out"));
    let stderr_path = run_dir.join(format!("{run_id}.err"));

    let stdout = create_inheritable_file(&stdout_path, GENERIC_WRITE, CREATE_ALWAYS)?;
    let stderr = create_inheritable_file(&stderr_path, GENERIC_WRITE, CREATE_ALWAYS)?;
    let stdin = create_inheritable_file(Path::new("NUL"), GENERIC_READ, OPEN_EXISTING)?;

    let stdio = StdioHandles {
        stdin: stdin.raw(),
        stdout: stdout.raw(),
        stderr: stderr.raw(),
    };
    let spawn_result = match mechanism {
        Mechanism::AppContainer => {
            let profile = appcontainer::ensure_profile(&canonical_workspace);
            match profile {
                Ok(profile) => {
                    spawn_appcontainer(&confined.argv, &spawn_cwd, &profile.sid, stdio, null())
                }
                Err(error) => Err(error),
            }
        }
        Mechanism::RestrictedToken => {
            let cap_sid = sid::load_or_create_cap_sid(provider.data_dir(), &canonical_workspace);
            match cap_sid {
                Ok(cap_sid) => match super::token::create(&cap_sid) {
                    Ok(token) => {
                        spawn_restricted(&confined.argv, &spawn_cwd, &token, stdio, null())
                    }
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            }
        }
    };

    // The child owns inherited copies; close the parent handles before reading.
    drop(stdin);
    drop(stdout);
    drop(stderr);

    let spawned = match spawn_result {
        Ok(spawned) => spawned,
        Err(error) => {
            let _ = std::fs::remove_file(&stdout_path);
            let _ = std::fs::remove_file(&stderr_path);
            return Err(SandboxError::SpawnFailed {
                program: confined.argv[0].clone(),
                source: error,
            });
        }
    };

    let wait_result = wait_for_process(&spawned, timeout);
    let stdout_capture = read_capped(&stdout_path, DEFAULT_MAX_OUTPUT_BYTES);
    let stderr_capture = read_capped(&stderr_path, DEFAULT_MAX_OUTPUT_BYTES);
    let _ = std::fs::remove_file(&stdout_path);
    let _ = std::fs::remove_file(&stderr_path);

    let exit_code = wait_result?;
    let (stdout_text, stdout_truncated) = stdout_capture.map_err(SandboxError::Io)?;
    let (stderr_text, stderr_truncated) = stderr_capture.map_err(SandboxError::Io)?;
    Ok(ExecOutcome {
        exit_code,
        stdout: stdout_text,
        stderr: stderr_text,
        truncated: stdout_truncated || stderr_truncated,
        enforcement: confined.enforcement,
        degraded_reasons,
    })
}

/// Spawns a long-lived confined child with anonymous stdio pipes (`P17`).
///
/// The caller must have run [`SandboxProvider::confine`] first; this function
/// re-validates the prepared mechanism and fails closed when the workspace was
/// not prepared. Child pipe ends are inheritable, parent ends are not.
pub(crate) fn execute_confined_streaming_with_provider(
    provider: &WindowsSandboxProvider,
    confined: &ConfinedArgv,
    policy: &SandboxPolicy,
    cwd: &Path,
    env: &[(String, String)],
) -> Result<SandboxChild, SandboxError> {
    if confined.argv.is_empty() {
        return Err(SandboxError::PolicyViolation {
            reason: "confined argv must not be empty".to_string(),
        });
    }
    if policy.mode == SandboxMode::DangerFullAccess {
        return Err(SandboxError::Unavailable {
            policy: policy.mode,
            reasons: vec![
                "streaming execution requires a confined sandbox mode; host process spawning is not allowed"
                    .to_string(),
            ],
        });
    }

    let canonical_workspace = std::fs::canonicalize(&policy.workspace_root).map_err(|error| {
        SandboxError::PolicyViolation {
            reason: format!(
                "workspace_root {} cannot be canonicalized: {error}",
                policy.workspace_root.display()
            ),
        }
    })?;
    let canonical_cwd =
        std::fs::canonicalize(cwd).map_err(|error| SandboxError::PolicyViolation {
            reason: format!("cwd {} cannot be canonicalized: {error}", cwd.display()),
        })?;
    let spawn_cwd = PathBuf::from(sid::display_path(&canonical_cwd));
    let Some((mechanism, prepared_mode)) = provider.prepared_for(&canonical_workspace) else {
        return Err(SandboxError::Unavailable {
            policy: policy.mode,
            reasons: vec![
                "Windows sandbox was not prepared by a preceding confine() call".to_string(),
            ],
        });
    };
    if prepared_mode != policy.mode {
        return Err(SandboxError::PolicyViolation {
            reason: format!(
                "Windows sandbox was prepared for {prepared_mode}, not {}",
                policy.mode
            ),
        });
    }

    let environment = build_environment_block(env)?;
    let environment_ptr = environment.as_ptr().cast::<c_void>();

    let stdin_pipe = create_pipe()?;
    let stdout_pipe = create_pipe()?;
    let stderr_pipe = create_pipe()?;
    // The child owns the other end of each pipe. Parent ends must never leak
    // into another child through handle inheritance.
    set_non_inheritable(stdin_pipe.write.raw())?;
    set_non_inheritable(stdout_pipe.read.raw())?;
    set_non_inheritable(stderr_pipe.read.raw())?;

    let stdio = StdioHandles {
        stdin: stdin_pipe.read.raw(),
        stdout: stdout_pipe.write.raw(),
        stderr: stderr_pipe.write.raw(),
    };
    let spawn_result = match mechanism {
        Mechanism::AppContainer => {
            let profile = appcontainer::ensure_profile(&canonical_workspace);
            match profile {
                Ok(profile) => spawn_appcontainer(
                    &confined.argv,
                    &spawn_cwd,
                    &profile.sid,
                    stdio,
                    environment_ptr,
                ),
                Err(error) => Err(error),
            }
        }
        Mechanism::RestrictedToken => {
            let cap_sid = sid::load_or_create_cap_sid(provider.data_dir(), &canonical_workspace);
            match cap_sid {
                Ok(cap_sid) => match super::token::create(&cap_sid) {
                    Ok(token) => {
                        spawn_restricted(&confined.argv, &spawn_cwd, &token, stdio, environment_ptr)
                    }
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            }
        }
    };

    // The child owns inherited copies; close the parent's child-side handles
    // before handing the host-side ends to the caller.
    drop(stdin_pipe.read);
    drop(stdout_pipe.write);
    drop(stderr_pipe.write);

    let spawned = spawn_result.map_err(|error| SandboxError::SpawnFailed {
        program: confined.argv[0].clone(),
        source: error,
    })?;

    let stdin = SandboxStdin::from_file(file_from_handle(stdin_pipe.write.into_raw()));
    let stdout = SandboxStdout::from_file(file_from_handle(stdout_pipe.read.into_raw()));
    let stderr = SandboxStderr::from_file(file_from_handle(stderr_pipe.read.into_raw()));
    Ok(SandboxChild::new(
        spawned.pid,
        spawned.process,
        stdin,
        stdout,
        stderr,
    ))
}

struct PipeEnds {
    read: OwnedHandle,
    write: OwnedHandle,
}

fn create_pipe() -> io::Result<PipeEnds> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let mut read: HANDLE = null_mut();
    let mut write: HANDLE = null_mut();
    // SAFETY: both handles are valid out-parameters and `attributes` is
    // initialized. `CreatePipe` creates a synchronous anonymous pipe.
    let ok = unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let read = OwnedHandle::from_raw(read)
        .ok_or_else(|| io::Error::other("CreatePipe returned a null read handle"))?;
    let write = OwnedHandle::from_raw(write)
        .ok_or_else(|| io::Error::other("CreatePipe returned a null write handle"))?;
    Ok(PipeEnds { read, write })
}

fn set_non_inheritable(handle: HANDLE) -> io::Result<()> {
    // SAFETY: the handle is valid and these are valid flag/value arguments.
    let ok = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn file_from_handle(handle: HANDLE) -> std::fs::File {
    // SAFETY: ownership was transferred from OwnedHandle::into_raw.
    unsafe { std::fs::File::from_raw_handle(handle as RawHandle) }
}

fn build_environment_block(env: &[(String, String)]) -> Result<Vec<u16>, SandboxError> {
    let mut entries = Vec::with_capacity(env.len());
    for (key, value) in env {
        if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
            return Err(SandboxError::PolicyViolation {
                reason: format!(
                    "invalid environment entry {key:?}; keys must be non-empty and contain no '=' or NUL"
                ),
            });
        }
        entries.push(format!("{key}={value}"));
    }
    // Windows recommends a case-insensitively sorted block.
    entries.sort_by_key(|left| left.to_ascii_uppercase());

    let mut block = Vec::new();
    for entry in entries {
        block.extend(entry.encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        // An empty environment block is still double-NUL terminated.
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// Convenience wrapper that creates a provider with the default data directory.
pub fn execute(
    argv: &[String],
    policy: &SandboxPolicy,
    cwd: &Path,
    timeout: Duration,
) -> Result<ExecOutcome, SandboxError> {
    let provider = WindowsSandboxProvider::new();
    execute_with_provider(&provider, argv, policy, cwd, timeout)
}

#[derive(Clone, Copy)]
struct StdioHandles {
    stdin: HANDLE,
    stdout: HANDLE,
    stderr: HANDLE,
}

struct SpawnedProcess {
    process: OwnedHandle,
    pid: u32,
}

fn unique_run_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{counter}", std::process::id())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_inheritable_file(path: &Path, access: u32, disposition: u32) -> io::Result<OwnedHandle> {
    use std::os::windows::ffi::OsStrExt;
    let wpath: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: `wpath` is NUL-terminated and `attributes` is initialized.
    let handle = unsafe {
        CreateFileW(
            wpath.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &attributes,
            disposition,
            FILE_ATTRIBUTE_TEMPORARY,
            null_mut(),
        )
    };
    OwnedHandle::from_raw(handle).ok_or_else(io::Error::last_os_error)
}

fn build_command_line(argv: &[String]) -> Vec<u16> {
    let mut line = String::new();
    for (index, arg) in argv.iter().enumerate() {
        if index > 0 {
            line.push(' ');
        }
        append_quoted_arg(arg, &mut line);
    }
    wide(&line)
}

/// Quotes one argument using the MSVC runtime rules so `CreateProcess` sees the
/// original argv boundaries.
fn append_quoted_arg(arg: &str, out: &mut String) {
    if !arg.is_empty() && !arg.chars().any(|ch| ch == ' ' || ch == '\t' || ch == '"') {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                out.push(ch);
                backslashes = 0;
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
}

fn startup_info(stdio: StdioHandles) -> STARTUPINFOW {
    STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpReserved: null_mut(),
        lpDesktop: null_mut(),
        lpTitle: null_mut(),
        dwX: 0,
        dwY: 0,
        dwXSize: 0,
        dwYSize: 0,
        dwXCountChars: 0,
        dwYCountChars: 0,
        dwFillAttribute: 0,
        dwFlags: STARTF_USESTDHANDLES,
        wShowWindow: 0,
        cbReserved2: 0,
        lpReserved2: null_mut(),
        hStdInput: stdio.stdin,
        hStdOutput: stdio.stdout,
        hStdError: stdio.stderr,
    }
}

fn spawn_restricted(
    argv: &[String],
    cwd: &Path,
    token: &RestrictedToken,
    stdio: StdioHandles,
    environment: *const c_void,
) -> io::Result<SpawnedProcess> {
    use std::os::windows::ffi::OsStrExt;
    let mut command_line = build_command_line(argv);
    let wcwd: Vec<u16> = cwd
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let si = startup_info(stdio);
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // SAFETY: command line/cwd are NUL-terminated, `si` is initialized and the
    // token handle is alive for the call.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.raw(),
            null(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS,
            environment,
            wcwd.as_ptr(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    finish_spawn(pi)
}

fn spawn_appcontainer(
    argv: &[String],
    cwd: &Path,
    sid: &Sid,
    stdio: StdioHandles,
    environment: *const c_void,
) -> io::Result<SpawnedProcess> {
    use std::os::windows::ffi::OsStrExt;
    let mut command_line = build_command_line(argv);
    let wcwd: Vec<u16> = cwd
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: sid.as_ptr(),
        Capabilities: null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let mut size = 0usize;
    // SAFETY: the first call queries the required size.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
    }
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    // Use usize storage so the opaque list is pointer-aligned.
    let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
    let list = storage.as_mut_ptr() as *mut c_void;
    // SAFETY: `storage` is large enough and `size` was returned by the API.
    let ok = unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `capabilities` outlives the call; the attribute list owns a copy.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            &mut capabilities as *mut _ as *mut c_void,
            std::mem::size_of::<SECURITY_CAPABILITIES>(),
            null_mut(),
            null_mut(),
        )
    };
    if updated == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: the list was initialized above.
        unsafe {
            DeleteProcThreadAttributeList(list);
        }
        return Err(error);
    }

    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo = startup_info(stdio);
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.lpAttributeList = list;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // SAFETY: all pointers/strings are valid for the call.
    let ok = unsafe {
        CreateProcessW(
            null(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS | EXTENDED_STARTUPINFO_PRESENT,
            environment,
            wcwd.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    let error = if ok == 0 {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    // SAFETY: the list was initialized above.
    unsafe {
        DeleteProcThreadAttributeList(list);
    }
    if let Some(error) = error {
        return Err(error);
    }
    finish_spawn(pi)
}

fn finish_spawn(pi: PROCESS_INFORMATION) -> io::Result<SpawnedProcess> {
    // SAFETY: CreateProcess returned a valid thread handle.
    unsafe {
        CloseHandle(pi.hThread);
    }
    let process = OwnedHandle::from_raw(pi.hProcess)
        .ok_or_else(|| io::Error::other("CreateProcess returned a null process handle"))?;
    Ok(SpawnedProcess {
        process,
        pid: pi.dwProcessId,
    })
}

fn wait_for_process(
    spawned: &SpawnedProcess,
    timeout: Duration,
) -> Result<Option<i32>, SandboxError> {
    let timeout_ms = if timeout.is_zero() {
        INFINITE
    } else {
        u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX)
    };
    // SAFETY: the process handle is valid.
    let wait = unsafe { WaitForSingleObject(spawned.process.raw(), timeout_ms) };
    match wait {
        WAIT_OBJECT_0 => {
            let mut code = 0u32;
            // SAFETY: the process has exited; the handle is valid.
            let ok = unsafe { GetExitCodeProcess(spawned.process.raw(), &mut code) };
            if ok == 0 {
                return Err(SandboxError::Io(io::Error::last_os_error()));
            }
            Ok(Some(code as i32))
        }
        WAIT_TIMEOUT => {
            kill_process_tree(spawned.pid);
            // Give tree termination a moment to release output handles, then
            // terminate the direct child if taskkill was unavailable/blocked.
            // SAFETY: the process handle is valid.
            let second = unsafe { WaitForSingleObject(spawned.process.raw(), 5000) };
            if second == WAIT_TIMEOUT {
                // SAFETY: the process handle is valid; exit code 1 is ignored
                // because the outcome is already a timeout.
                unsafe {
                    TerminateProcess(spawned.process.raw(), 1);
                    WaitForSingleObject(spawned.process.raw(), 1000);
                }
            }
            Err(SandboxError::Timeout {
                timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            })
        }
        WAIT_FAILED => Err(SandboxError::Io(io::Error::last_os_error())),
        other => Err(SandboxError::Io(io::Error::other(format!(
            "unexpected WaitForSingleObject result {other}"
        )))),
    }
}

pub(crate) fn kill_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn read_capped(path: &Path, max_bytes: usize) -> io::Result<(String, bool)> {
    let mut file = std::fs::File::open(path)?;
    let total = file.metadata()?.len() as usize;
    if total <= max_bytes {
        let mut bytes = Vec::with_capacity(total);
        file.read_to_end(&mut bytes)?;
        return Ok((String::from_utf8_lossy(&bytes).into_owned(), false));
    }
    let head_limit = max_bytes / 2;
    let tail_limit = max_bytes - head_limit;
    let mut head = vec![0u8; head_limit];
    file.read_exact(&mut head)?;
    file.seek(SeekFrom::End(-(tail_limit as i64)))?;
    let mut tail = vec![0u8; tail_limit];
    file.read_exact(&mut tail)?;

    let mut text = String::from_utf8_lossy(&head).into_owned();
    text.push_str(TRUNCATION_PREFIX);
    text.push_str(&(total - head_limit - tail_limit).to_string());
    text.push_str(TRUNCATION_SUFFIX);
    text.push_str(&String::from_utf8_lossy(&tail));
    Ok((text, true))
}

fn run_host(argv: &[String], cwd: &Path, timeout: Duration) -> Result<ExecOutcome, SandboxError> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;

    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .spawn()
        .map_err(|source| SandboxError::SpawnFailed {
            program: argv[0].clone(),
            source,
        })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SandboxError::Io(io::Error::other("stdout pipe unavailable")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| SandboxError::Io(io::Error::other("stderr pipe unavailable")))?;
    let stdout_thread = thread::spawn(move || collect_reader(stdout, DEFAULT_MAX_OUTPUT_BYTES));
    let stderr_thread = thread::spawn(move || collect_reader(stderr, DEFAULT_MAX_OUTPUT_BYTES));

    let deadline = std::time::Instant::now().checked_add(timeout);
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(SandboxError::Io(error));
            }
        }
        if let Some(deadline) = deadline {
            if std::time::Instant::now() >= deadline && !timeout.is_zero() {
                kill_process_tree(child.id());
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(SandboxError::Timeout {
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                });
            }
        }
        thread::sleep(Duration::from_millis(10));
    };

    let (stdout_text, stdout_truncated) = finish_reader(stdout_thread)?;
    let (stderr_text, stderr_truncated) = finish_reader(stderr_thread)?;
    Ok(ExecOutcome {
        exit_code: exit.code(),
        stdout: stdout_text,
        stderr: stderr_text,
        truncated: stdout_truncated || stderr_truncated,
        enforcement: crate::types::Enforcement::Full,
        degraded_reasons: Vec::new(),
    })
}

struct Captured {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
    truncated: bool,
}

fn collect_reader<R: Read>(mut reader: R, max_bytes: usize) -> io::Result<Captured> {
    let head_limit = max_bytes / 2;
    let tail_limit = max_bytes - head_limit;
    let mut head = Vec::with_capacity(head_limit.min(8192));
    let mut tail = Vec::new();
    let mut total = 0usize;
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read);
        let mut chunk = &buffer[..read];
        if head.len() < head_limit {
            let take = (head_limit - head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if !chunk.is_empty() {
            tail.extend_from_slice(chunk);
            if tail.len() > tail_limit {
                let overflow = tail.len() - tail_limit;
                tail.drain(..overflow);
            }
        }
    }
    Ok(Captured {
        head,
        tail,
        total,
        truncated: total > max_bytes,
    })
}

fn finish_reader(
    handle: std::thread::JoinHandle<io::Result<Captured>>,
) -> Result<(String, bool), SandboxError> {
    let captured = match handle.join() {
        Ok(result) => result.map_err(SandboxError::Io)?,
        Err(_) => {
            return Err(SandboxError::Io(io::Error::other(
                "output reader thread panicked",
            )))
        }
    };
    if !captured.truncated {
        let mut bytes = captured.head;
        bytes.extend_from_slice(&captured.tail);
        return Ok((String::from_utf8_lossy(&bytes).into_owned(), false));
    }
    let omitted = captured
        .total
        .saturating_sub(captured.head.len() + captured.tail.len());
    let mut text = String::from_utf8_lossy(&captured.head).into_owned();
    text.push_str(TRUNCATION_PREFIX);
    text.push_str(&omitted.to_string());
    text.push_str(TRUNCATION_SUFFIX);
    text.push_str(&String::from_utf8_lossy(&captured.tail));
    Ok((text, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_preserves_empty_and_spaced_arguments() {
        let line = build_command_line(&[
            "cmd.exe".to_string(),
            "/c".to_string(),
            "echo hello world".to_string(),
            String::new(),
            "a\"b".to_string(),
            "trailing slash\\".to_string(),
        ]);
        let text = String::from_utf16_lossy(&line[..line.len() - 1]);
        assert!(text.contains(r#""echo hello world""#), "{text}");
        assert!(text.contains(r#""""#), "{text}");
        assert!(text.contains(r#""a\"b""#), "{text}");
        assert!(text.ends_with(r#""trailing slash\\""#), "{text}");
    }
}

//! Shell tools exposed through the [`Tool`] contract.
//!
//! These are thin adapters over [`ShellManager`]: they parse arguments,
//! translate [`ShellError`] into stable observation codes, and never panic.
//! The manager itself is supplied by [`ToolContext::shell`]; approval and
//! sandboxing are layered outside this module (P9/P10).
//!
//! Tools:
//!
//! - [`ShellExecTool`] (`shell_exec`) — run a command in a new or reused
//!   session, returning the head/tail output window and its artifact pointer.
//! - [`WriteStdinTool`] (`write_stdin`) — feed raw bytes to an interactive
//!   program.
//! - [`ShellKillTool`] (`shell_kill`) — terminate a session.
//! - [`ShellRecallTool`] (`shell_recall`) — read any byte range from the
//!   session's latest output artifact.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::fs::{arg_str, invalid_args, opt_str};
use crate::sandbox::{run_sandboxed, shell_argv, SandboxRequest};
use crate::types::{
    OutputSafety, RiskLevel, SideEffectScope, Tool, ToolContext, ToolResult, ToolSpec, ToolStatus,
};
use witcode_sandbox::SandboxMode;

use super::{ShellChunk, ShellError};

/// Tool name of the command runner.
pub const SHELL_EXEC_TOOL: &str = "shell_exec";
/// Tool name of the stdin writer.
pub const WRITE_STDIN_TOOL: &str = "write_stdin";
/// Tool name of the session killer.
pub const SHELL_KILL_TOOL: &str = "shell_kill";
/// Tool name of the artifact recaller.
pub const SHELL_RECALL_TOOL: &str = "shell_recall";

/// Upper bound accepted for `timeout_ms` (24 h), mirroring the manager.
pub const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// Lower bound accepted for `max_output_bytes`, mirroring the manager.
pub const MIN_OUTPUT_BYTES: usize = 512;
/// Upper bound accepted for a single `shell_recall` read (1 MiB).
pub const MAX_RECALL_BYTES: usize = 1024 * 1024;

/// All built-in shell tools in registration order.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ShellExecTool::new()),
        Arc::new(WriteStdinTool::new()),
        Arc::new(ShellKillTool::new()),
        Arc::new(ShellRecallTool::new()),
    ]
}

/// Builds a high-risk, system-scoped, mutating tool spec.
fn system_writer_spec(name: &str, description: &str, input_schema: Value) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema,
        output_safety: OutputSafety::Exact,
        risk_level: RiskLevel::High,
        side_effect_scope: SideEffectScope::System,
        read_only: false,
        destructive: false,
        always_ask: false,
    }
}

/// `shell_exec`: run a command through the PTY shell manager.
pub struct ShellExecTool {
    spec: ToolSpec,
}

impl ShellExecTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: system_writer_spec(
                SHELL_EXEC_TOOL,
                "Run a command in a persistent PTY shell rooted at the workspace. Reusing `session_id` keeps the working directory and environment. Output is returned as a head/tail window; the full log is listed in artifact_refs and can be fetched with shell_recall. When the host attaches a sandbox execution world, the command instead runs non-interactively through the sandbox and `session_id`/`max_output_bytes` do not apply.",
                json!({
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Command line to run in the shell."
                        },
                        "session_id": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Existing session to reuse. Omit to start a new session. Not supported when a sandbox execution world is attached."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["read_only", "workspace_write", "danger_full_access"],
                            "description": "Sandbox policy used when a sandbox execution world is attached. Defaults to workspace_write."
                        },
                        "timeout_ms": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": MAX_TIMEOUT_MS,
                            "description": "Maximum time to wait for the command to go idle. Defaults to 120000. A timeout leaves the session alive."
                        },
                        "max_output_bytes": {
                            "type": "integer",
                            "minimum": MIN_OUTPUT_BYTES,
                            "maximum": crate::shell::DEFAULT_MAX_OUTPUT_BYTES,
                            "description": "Maximum number of output bytes returned inline. Defaults to 16384 and is clamped to [512, 16384]."
                        }
                    },
                    "required": ["command"],
                    "additionalProperties": false
                }),
            ),
        }
    }
}

impl Default for ShellExecTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for ShellExecTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        let command = match arg_str(&args, "command") {
            Ok(command) => command,
            Err(error) => return error,
        };
        if command.trim().is_empty() {
            return invalid_args("`command` must not be empty");
        }
        let session_id = match opt_str(&args, "session_id") {
            Ok(session_id) => session_id,
            Err(error) => return error,
        };
        if session_id.is_some_and(|id| id.trim().is_empty()) {
            return invalid_args("`session_id` must not be empty");
        }
        let timeout_ms = match opt_u64(&args, "timeout_ms") {
            Ok(None) => None,
            Ok(Some(0)) => return invalid_args("`timeout_ms` must be >= 1"),
            Ok(Some(value)) if value > MAX_TIMEOUT_MS => {
                return invalid_args(format!("`timeout_ms` must be <= {MAX_TIMEOUT_MS}"))
            }
            Ok(Some(value)) => Some(value),
            Err(error) => return error,
        };
        let max_output_bytes = match opt_usize(&args, "max_output_bytes") {
            Ok(None) => None,
            Ok(Some(value)) if value < MIN_OUTPUT_BYTES => {
                return invalid_args(format!("`max_output_bytes` must be >= {MIN_OUTPUT_BYTES}"))
            }
            Ok(Some(value)) => Some(value),
            Err(error) => return error,
        };
        let mode = match opt_str(&args, "mode") {
            Ok(None) => SandboxMode::WorkspaceWrite,
            Ok(Some("read_only")) => SandboxMode::ReadOnly,
            Ok(Some("workspace_write")) => SandboxMode::WorkspaceWrite,
            Ok(Some("danger_full_access")) => SandboxMode::DangerFullAccess,
            Ok(Some(other)) => {
                return invalid_args(format!(
                    "`mode` must be one of read_only, workspace_write, danger_full_access (got {other:?})"
                ))
            }
            Err(error) => return error,
        };

        if let Some(world) = ctx.sandbox_world().cloned() {
            if session_id.is_some() {
                return invalid_args(
                    "`session_id` is not supported when shell_exec runs through the sandbox",
                );
            }
            let request = SandboxRequest {
                argv: shell_argv(command),
                cwd: None,
                mode,
                timeout_ms,
            };
            let mut result = run_sandboxed(&world, ctx, &request);
            if !result.is_error() {
                result.summary = format!(
                    "Ran command in sandbox (non-interactive, mode: {mode}); {}",
                    result.summary
                );
            }
            return result;
        }

        let Some(shell) = ctx.shell_manager().cloned() else {
            return shell_unavailable();
        };
        match shell.shell_exec(command, session_id, timeout_ms, max_output_bytes) {
            Ok(chunk) => {
                let mut result = chunk_result(
                    format!("Ran command in shell session `{}`", chunk.session_id),
                    chunk,
                );
                if !result.is_error() {
                    result.summary.push_str(
                        "; host shell, enforcement=partial (no sandbox execution world attached)",
                    );
                }
                result
            }
            Err(error) => shell_error(error),
        }
    }
}

/// `write_stdin`: feed raw bytes to an interactive shell program.
pub struct WriteStdinTool {
    spec: ToolSpec,
}

impl WriteStdinTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: system_writer_spec(
                WRITE_STDIN_TOOL,
                "Write raw bytes to a live PTY shell session (for interactive programs and confirmations). Newlines are not appended; include `\\n` or `\\r` yourself.",
                json!({
                    "type": "object",
                    "properties": {
                        "session_id": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Live session to write to."
                        },
                        "data": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Bytes to write, exactly as supplied."
                        }
                    },
                    "required": ["session_id", "data"],
                    "additionalProperties": false
                }),
            ),
        }
    }
}

impl Default for WriteStdinTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for WriteStdinTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        let session_id = match required_session_id(&args) {
            Ok(id) => id,
            Err(error) => return error,
        };
        let data = match arg_str(&args, "data") {
            Ok(data) => data,
            Err(error) => return error,
        };
        if data.is_empty() {
            return invalid_args("`data` must not be empty");
        }

        let Some(shell) = ctx.shell_manager().cloned() else {
            return shell_unavailable();
        };
        match shell.write_stdin(session_id, data) {
            Ok(chunk) => chunk_result(
                format!("Wrote to shell session `{}`", chunk.session_id),
                chunk,
            ),
            Err(error) => shell_error(error),
        }
    }
}

/// `shell_kill`: terminate a PTY shell session.
pub struct ShellKillTool {
    spec: ToolSpec,
}

impl ShellKillTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: system_writer_spec(
                SHELL_KILL_TOOL,
                "Terminate a PTY shell session and its running command. Killing an already-exited session is a no-op that still reports the known exit code.",
                json!({
                    "type": "object",
                    "properties": {
                        "session_id": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Session to terminate."
                        }
                    },
                    "required": ["session_id"],
                    "additionalProperties": false
                }),
            ),
        }
    }
}

impl Default for ShellKillTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for ShellKillTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        let session_id = match required_session_id(&args) {
            Ok(id) => id,
            Err(error) => return error,
        };

        let Some(shell) = ctx.shell_manager().cloned() else {
            return shell_unavailable();
        };
        match shell.shell_kill(session_id) {
            Ok(exit_code) => {
                let mut summary = format!("Killed shell session `{session_id}`");
                if let Some(code) = exit_code {
                    summary.push_str(&format!(" (exit code {code})"));
                }
                ToolResult::ok(summary)
            }
            Err(error) => shell_error(error),
        }
    }
}

/// `shell_recall`: read a byte range from the session's latest output log.
pub struct ShellRecallTool {
    spec: ToolSpec,
}

impl ShellRecallTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec::new(
                SHELL_RECALL_TOOL,
                "Read a byte range from a shell session's most recent output artifact. Offsets are byte offsets, not line numbers. Reads are capped at 1 MiB; recall works after the shell exits.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Session whose latest artifact should be read."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Byte offset to start reading at."
                    },
                    "len": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_RECALL_BYTES,
                        "description": "Number of bytes to read, capped at 1048576."
                    }
                },
                "required": ["session_id", "offset", "len"],
                "additionalProperties": false
            })),
        }
    }
}

impl Default for ShellRecallTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for ShellRecallTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        let session_id = match required_session_id(&args) {
            Ok(id) => id,
            Err(error) => return error,
        };
        let offset = match required_u64(&args, "offset") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let len = match required_u64(&args, "len") {
            Ok(0) => return invalid_args("`len` must be >= 1"),
            Ok(value) => {
                let value = usize::try_from(value).map_err(|_| invalid_args("`len` is too large"));
                match value {
                    Ok(value) => value,
                    Err(error) => return error,
                }
            }
            Err(error) => return error,
        };
        if len > MAX_RECALL_BYTES {
            return invalid_args(format!("`len` must be <= {MAX_RECALL_BYTES}"));
        }

        let Some(shell) = ctx.shell_manager().cloned() else {
            return shell_unavailable();
        };
        match shell.shell_recall(session_id, offset, len) {
            Ok(chunk) => chunk_result(
                format!(
                    "Recalled {len} byte(s) at offset {offset} from shell session `{session_id}`"
                ),
                chunk,
            ),
            Err(error) => shell_error(error),
        }
    }
}

/// Converts a [`ShellChunk`] into a tool observation.
fn chunk_result(base_summary: String, chunk: ShellChunk) -> ToolResult {
    let mut summary = format!("{base_summary} ({} observed byte(s)", chunk.total_bytes);
    if let Some(code) = chunk.exit_code {
        summary.push_str(&format!(", exit code {code}"));
    }
    summary.push(')');
    if chunk.truncated {
        summary.push_str("; output truncated");
    }
    if chunk.timed_out {
        summary.push_str("; timed out, the command may still be running");
    }

    let artifact_refs: Vec<String> = chunk.artifact_ref.into_iter().collect();
    let body = if chunk.text.is_empty() {
        None
    } else {
        Some(chunk.text)
    };
    let status = if chunk.truncated {
        ToolStatus::Truncated
    } else if body.is_none() {
        ToolStatus::Empty
    } else {
        ToolStatus::Ok
    };
    let code = if chunk.timed_out {
        Some("timeout".to_owned())
    } else if chunk.truncated {
        Some("truncated".to_owned())
    } else {
        None
    };

    ToolResult {
        status,
        code,
        summary,
        body,
        truncated: chunk.truncated,
        artifact_refs,
    }
}

/// Observation returned when the host did not attach a PTY shell manager.
fn shell_unavailable() -> ToolResult {
    ToolResult::error(
        "shell_unavailable",
        "Shell tools are disabled: no PTY shell manager is attached to this session.",
    )
}

/// Maps a manager error to a stable observation code.
fn shell_error(error: ShellError) -> ToolResult {
    let (code, summary) = match error {
        ShellError::SessionNotFound { session_id } => (
            "session_not_found",
            format!("Shell session `{session_id}` does not exist."),
        ),
        ShellError::SessionExited { session_id } => (
            "session_exited",
            format!(
                "Shell session `{session_id}` has already exited; start a new session by omitting `session_id`."
            ),
        ),
        ShellError::InvalidSessionId { reason } => {
            ("invalid_session_id", format!("Invalid shell session id: {reason}"))
        }
        ShellError::InvalidInput { reason } => {
            ("invalid_args", format!("Invalid shell request: {reason}"))
        }
        ShellError::Spawn { program, reason } => (
            "shell_spawn_failed",
            format!("Failed to spawn shell `{program}`: {reason}"),
        ),
        ShellError::Pty { reason } => ("shell_pty_error", format!("PTY failure: {reason}")),
        ShellError::Write {
            session_id,
            reason,
        } => (
            "shell_write_failed",
            format!("Failed to write to shell session `{session_id}`: {reason}"),
        ),
        ShellError::NoArtifact { session_id } => (
            "no_artifact",
            format!("Shell session `{session_id}` has no output artifact yet."),
        ),
        ShellError::ArtifactIo { path, reason } => (
            "artifact_io_error",
            format!("Shell artifact I/O failed for `{path}`: {reason}"),
        ),
        ShellError::Thread { reason } => (
            "shell_thread_error",
            format!("Failed to start the shell reader thread: {reason}"),
        ),
    };
    ToolResult::error(code, summary)
}

/// Extracts and validates a required non-empty `session_id`.
fn required_session_id(args: &Value) -> Result<&str, ToolResult> {
    let session_id = arg_str(args, "session_id")?;
    if session_id.trim().is_empty() {
        return Err(invalid_args("`session_id` must not be empty"));
    }
    Ok(session_id)
}

/// Extracts an optional non-negative integer argument as `u64`.
fn opt_u64(args: &Value, key: &str) -> Result<Option<u64>, ToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid_args(format!("`{key}` must be a non-negative integer"))),
    }
}

/// Extracts an optional non-negative integer argument as `usize`.
fn opt_usize(args: &Value, key: &str) -> Result<Option<usize>, ToolResult> {
    match opt_u64(args, key)? {
        None => Ok(None),
        Some(value) => usize::try_from(value)
            .map(Some)
            .map_err(|_| invalid_args(format!("`{key}` is too large"))),
    }
}

/// Extracts a required non-negative integer argument as `u64`.
fn required_u64(args: &Value, key: &str) -> Result<u64, ToolResult> {
    match args.get(key) {
        Some(value) => value
            .as_u64()
            .ok_or_else(|| invalid_args(format!("`{key}` must be a non-negative integer"))),
        None => Err(invalid_args(format!("missing required argument `{key}`"))),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::shell::ShellManager;
    use crate::types::{FilePipeline, ToolContext, ToolStatus};

    fn context(root: &std::path::Path) -> ToolContext {
        let pipeline = Arc::new(FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts"))
    }

    fn assert_invalid(result: &ToolResult) {
        assert_eq!(
            result.status,
            ToolStatus::Error,
            "expected error observation: {result:?}"
        );
        assert_eq!(
            result.code.as_deref(),
            Some("invalid_args"),
            "expected invalid_args: {result:?}"
        );
    }

    #[test]
    fn builtin_shell_tools_have_contract_specs() {
        let tools = builtin_tools();
        let names: Vec<&str> = tools.iter().map(|tool| tool.spec().name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                SHELL_EXEC_TOOL,
                WRITE_STDIN_TOOL,
                SHELL_KILL_TOOL,
                SHELL_RECALL_TOOL
            ]
        );

        for tool in &tools[..3] {
            let spec = tool.spec();
            assert_eq!(spec.risk_level, RiskLevel::High, "{}", spec.name);
            assert_eq!(
                spec.side_effect_scope,
                SideEffectScope::System,
                "{}",
                spec.name
            );
            assert!(!spec.read_only, "{}", spec.name);
            assert!(!spec.destructive, "{}", spec.name);
            assert_eq!(spec.output_safety, OutputSafety::Exact, "{}", spec.name);
        }

        let recall = tools[3].spec();
        assert_eq!(recall.name, SHELL_RECALL_TOOL);
        assert_eq!(recall.risk_level, RiskLevel::Low);
        assert_eq!(recall.side_effect_scope, SideEffectScope::None);
        assert!(recall.read_only);
        assert!(!recall.destructive);
    }

    #[test]
    fn shell_exec_without_manager_reports_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let registry = crate::ToolRegistry::with_builtins();

        let result = registry.execute("shell_exec", &mut ctx, json!({"command": "echo hi"}));
        assert!(result.is_error(), "{result:?}");
        assert_eq!(result.code.as_deref(), Some("shell_unavailable"));
    }

    #[test]
    fn shell_exec_runs_echo_through_manager() {
        let dir = tempfile::tempdir().unwrap();
        let shell = Arc::new(ShellManager::new(dir.path(), dir.path().join("artifacts")));
        shell.ensure_session(Some("tool-echo")).unwrap();
        let mut ctx = context(dir.path()).with_shell(Arc::clone(&shell));
        let registry = crate::ToolRegistry::with_builtins();

        let result = registry.execute(
            "shell_exec",
            &mut ctx,
            json!({
                "command": "echo witcode_tool_marker",
                "session_id": "tool-echo",
                "timeout_ms": 20_000
            }),
        );

        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
        let body = result.body.as_deref().unwrap_or_default();
        assert!(
            body.contains("witcode_tool_marker"),
            "expected marker in body: {body:?}"
        );
        assert!(!result.truncated);
        assert!(!result.artifact_refs.is_empty(), "{result:?}");
        assert!(result.summary.contains("tool-echo"), "{}", result.summary);

        shell.shell_kill("tool-echo").unwrap();
    }

    #[test]
    fn shell_exec_arguments_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let tool = ShellExecTool::new();

        for args in [
            json!({}),
            json!({"command": ""}),
            json!({"command": "   "}),
            json!({"command": 42}),
            json!({"command": "echo hi", "session_id": ""}),
            json!({"command": "echo hi", "timeout_ms": 0}),
            json!({"command": "echo hi", "timeout_ms": "fast"}),
            json!({"command": "echo hi", "max_output_bytes": 1}),
            json!({"command": "echo hi", "max_output_bytes": "big"}),
        ] {
            let result = tool.execute(&mut ctx, args.clone());
            assert_invalid(&result);
            assert_eq!(result.code.as_deref(), Some("invalid_args"), "{args}");
        }
    }

    #[test]
    fn write_stdin_arguments_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let tool = WriteStdinTool::new();

        for args in [
            json!({}),
            json!({"session_id": "s"}),
            json!({"data": "y\n"}),
            json!({"session_id": "", "data": "y\n"}),
            json!({"session_id": "s", "data": ""}),
            json!({"session_id": 1, "data": "y\n"}),
            json!({"session_id": "s", "data": 1}),
        ] {
            let result = tool.execute(&mut ctx, args.clone());
            assert_invalid(&result);
            assert_eq!(result.code.as_deref(), Some("invalid_args"), "{args}");
        }

        let valid = tool.execute(&mut ctx, json!({"session_id": "s", "data": "y\n"}));
        assert_eq!(valid.code.as_deref(), Some("shell_unavailable"));
    }

    #[test]
    fn shell_kill_arguments_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let tool = ShellKillTool::new();

        for args in [
            json!({}),
            json!({"session_id": ""}),
            json!({"session_id": 7}),
        ] {
            let result = tool.execute(&mut ctx, args.clone());
            assert_invalid(&result);
            assert_eq!(result.code.as_deref(), Some("invalid_args"), "{args}");
        }

        let valid = tool.execute(&mut ctx, json!({"session_id": "s"}));
        assert_eq!(valid.code.as_deref(), Some("shell_unavailable"));
    }

    #[test]
    fn shell_recall_arguments_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let tool = ShellRecallTool::new();

        for args in [
            json!({}),
            json!({"session_id": "s"}),
            json!({"session_id": "s", "len": 16}),
            json!({"session_id": "s", "offset": 0}),
            json!({"session_id": "", "offset": 0, "len": 16}),
            json!({"session_id": "s", "offset": -1, "len": 16}),
            json!({"session_id": "s", "offset": 0, "len": 0}),
            json!({"session_id": "s", "offset": 0, "len": 1_048_577}),
            json!({"session_id": "s", "offset": 0, "len": "all"}),
        ] {
            let result = tool.execute(&mut ctx, args.clone());
            assert_invalid(&result);
            assert_eq!(result.code.as_deref(), Some("invalid_args"), "{args}");
        }

        let valid = tool.execute(&mut ctx, json!({"session_id": "s", "offset": 0, "len": 16}));
        assert_eq!(valid.code.as_deref(), Some("shell_unavailable"));
    }
}

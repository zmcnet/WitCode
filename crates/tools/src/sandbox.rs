//! `sandbox_exec`: confined, non-interactive command execution (P10).
//!
//! Contract: `data/decisions/0010-p10-sandbox-contract.md` §4; `SPEC-v2.md`
//! §7. Every command goes through [`witcode_sandbox::ExecutionWorld`]; an
//! unavailable provider is reported as `sandbox_unavailable` and is never
//! silently replaced by a host shell.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use witcode_sandbox::{ExecOutcome, ExecutionWorld, SandboxError, SandboxMode, SandboxPolicy};

use crate::fs::path::normalize_lexically;
use crate::fs::{arg_str, invalid_args, opt_u64};
use crate::types::{
    OutputSafety, RiskLevel, SideEffectScope, Tool, ToolContext, ToolResult, ToolSpec, ToolStatus,
};

/// Tool name of the sandboxed command runner.
pub const SANDBOX_EXEC_TOOL: &str = "sandbox_exec";
/// Default timeout when `timeout_ms` is omitted (2 minutes).
pub const DEFAULT_SANDBOX_TIMEOUT_MS: u64 = 120_000;
/// Upper bound for `timeout_ms` (24 h).
pub const MAX_SANDBOX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// Maximum argv length accepted from the model.
pub const MAX_ARGV_LEN: usize = 1024;

/// Creates the `sandbox_exec` tool.
pub struct SandboxExecTool {
    spec: ToolSpec,
}

impl SandboxExecTool {
    /// Creates the tool.
    pub fn new() -> Self {
        Self {
            spec: ToolSpec {
                name: SANDBOX_EXEC_TOOL.to_owned(),
                description: "Run a command inside the platform sandbox. `argv` is spawned directly (no shell parsing); use a shell explicitly if you need shell syntax. An unavailable sandbox fails closed and never falls back to the host. Read-only denies workspace writes; workspace-write allows the workspace root; danger-full-access is an explicit escape hatch.".to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "argv": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": MAX_ARGV_LEN,
                            "items": {"type": "string", "minLength": 1}
                        },
                        "cwd": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Working directory. Defaults to the workspace root; confined modes require a path inside it."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["read_only", "workspace_write", "danger_full_access"],
                            "description": "Sandbox policy for this call."
                        },
                        "timeout_ms": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": MAX_SANDBOX_TIMEOUT_MS,
                            "description": "Execution deadline. Defaults to 120000 ms."
                        }
                    },
                    "required": ["argv", "mode"],
                    "additionalProperties": false
                }),
                output_safety: OutputSafety::Exact,
                risk_level: RiskLevel::High,
                side_effect_scope: SideEffectScope::System,
                read_only: false,
                destructive: false,
                always_ask: false,
            },
        }
    }
}

impl Default for SandboxExecTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for SandboxExecTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(&self, ctx: &mut ToolContext, args: Value) -> ToolResult {
        let request = match SandboxRequest::parse(&args) {
            Ok(request) => request,
            Err(error) => return error,
        };
        let Some(world) = ctx.sandbox_world().cloned() else {
            return sandbox_unavailable("no sandbox execution world is attached");
        };
        run_sandboxed(&world, ctx, &request)
    }
}

/// Parsed and validated `sandbox_exec` arguments.
pub(crate) struct SandboxRequest {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub mode: SandboxMode,
    pub timeout_ms: Option<u64>,
}

impl SandboxRequest {
    fn parse(args: &Value) -> Result<Self, ToolResult> {
        let Some(Value::Array(raw_argv)) = args.get("argv") else {
            return Err(invalid_args("`argv` must be an array of strings"));
        };
        if raw_argv.is_empty() {
            return Err(invalid_args("`argv` must not be empty"));
        }
        if raw_argv.len() > MAX_ARGV_LEN {
            return Err(invalid_args(format!(
                "`argv` accepts at most {MAX_ARGV_LEN} items"
            )));
        }
        let mut argv = Vec::with_capacity(raw_argv.len());
        for (index, value) in raw_argv.iter().enumerate() {
            let Some(text) = value.as_str() else {
                return Err(invalid_args(format!("`argv[{index}]` must be a string")));
            };
            if text.is_empty() {
                return Err(invalid_args(format!("`argv[{index}]` must not be empty")));
            }
            if text.contains('\0') {
                return Err(invalid_args(format!("`argv[{index}]` contains NUL")));
            }
            argv.push(text.to_owned());
        }

        let mode = match arg_str(args, "mode")? {
            "read_only" => SandboxMode::ReadOnly,
            "workspace_write" => SandboxMode::WorkspaceWrite,
            "danger_full_access" => SandboxMode::DangerFullAccess,
            other => {
                return Err(invalid_args(format!(
                    "`mode` must be one of read_only, workspace_write, danger_full_access (got {other:?})"
                )))
            }
        };

        let cwd = match args.get("cwd") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.is_empty() => {
                return Err(invalid_args("`cwd` must not be empty"))
            }
            Some(Value::String(text)) if text.contains('\0') => {
                return Err(invalid_args("`cwd` must not contain NUL"))
            }
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(invalid_args("`cwd` must be a string")),
        };

        let timeout_ms = match opt_u64(args, "timeout_ms")? {
            None => None,
            Some(0) => return Err(invalid_args("`timeout_ms` must be >= 1")),
            Some(value) if value > MAX_SANDBOX_TIMEOUT_MS => {
                return Err(invalid_args(format!(
                    "`timeout_ms` must be <= {MAX_SANDBOX_TIMEOUT_MS}"
                )))
            }
            Some(value) => Some(value),
        };

        Ok(Self {
            argv,
            cwd,
            mode,
            timeout_ms,
        })
    }
}

/// Runs one sandbox request. Shared by `sandbox_exec` and `shell_exec`.
pub(crate) fn run_sandboxed(
    world: &Arc<ExecutionWorld>,
    ctx: &ToolContext,
    request: &SandboxRequest,
) -> ToolResult {
    let cwd = match resolve_cwd(ctx, request.cwd.as_deref(), request.mode) {
        Ok(cwd) => cwd,
        Err(error) => return error,
    };
    let policy = SandboxPolicy {
        session_id: Some(ctx.session_id.clone()),
        ..SandboxPolicy::new(request.mode, ctx.workspace_root.clone())
    };
    let timeout = Duration::from_millis(request.timeout_ms.unwrap_or(DEFAULT_SANDBOX_TIMEOUT_MS));

    match world.run(&request.argv, &policy, &cwd, timeout) {
        Ok(outcome) => sandbox_outcome(request.mode, &outcome),
        Err(error) => sandbox_error(error),
    }
}

/// Builds a non-interactive shell argv for `shell_exec` sandbox routing.
pub(crate) fn shell_argv(command: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let program = std::env::var_os("COMSPEC")
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| "cmd.exe".to_owned());
        vec![program, "/C".to_owned(), command.to_owned()]
    }
    #[cfg(not(windows))]
    {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

fn resolve_cwd(
    ctx: &ToolContext,
    requested: Option<&str>,
    mode: SandboxMode,
) -> Result<PathBuf, ToolResult> {
    let workspace = ctx
        .workspace_root
        .canonicalize()
        .unwrap_or_else(|_| ctx.workspace_root.clone());
    let candidate = match requested {
        None => workspace.clone(),
        Some(raw) => {
            let path = Path::new(raw);
            let joined = if path.is_absolute() {
                path.to_path_buf()
            } else {
                workspace.join(path)
            };
            normalize_lexically(&joined)
        }
    };

    let canonical = match candidate.canonicalize() {
        Ok(path) if path.is_dir() => path,
        Ok(_) => {
            return Err(ToolResult::error(
                "invalid_cwd",
                format!("`{}` is not a directory.", candidate.display()),
            ))
        }
        Err(error) => {
            return Err(ToolResult::error(
                "invalid_cwd",
                format!("Cannot use `{}` as cwd: {error}", candidate.display()),
            ))
        }
    };

    if mode != SandboxMode::DangerFullAccess && !canonical.starts_with(&workspace) {
        return Err(ToolResult::error(
            "sandbox_cwd_denied",
            format!(
                "cwd `{}` is outside the workspace; confined modes require a workspace path.",
                canonical.display()
            ),
        ));
    }
    Ok(canonical)
}

fn sandbox_outcome(mode: SandboxMode, outcome: &ExecOutcome) -> ToolResult {
    let exit = outcome
        .exit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "none".to_owned());
    let mut summary = format!(
        "Sandboxed command finished (mode: {mode}, exit code {exit}, enforcement: {})",
        outcome.enforcement
    );
    if !outcome.degraded_reasons.is_empty() {
        summary.push_str(&format!(
            "; degraded: {}",
            outcome.degraded_reasons.join("; ")
        ));
    }

    let mut body = String::new();
    if !outcome.stdout.is_empty() {
        body.push_str(&outcome.stdout);
    }
    if !outcome.stderr.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&outcome.stderr);
    }

    let body = (!body.is_empty()).then_some(body);
    let status = if outcome.truncated {
        ToolStatus::Truncated
    } else if body.is_none() {
        ToolStatus::Empty
    } else {
        ToolStatus::Ok
    };
    let code = if outcome.truncated {
        Some("truncated".to_owned())
    } else {
        None
    };
    ToolResult {
        status,
        code,
        summary,
        body,
        truncated: outcome.truncated,
        artifact_refs: Vec::new(),
    }
}

fn sandbox_unavailable(reason: impl Into<String>) -> ToolResult {
    ToolResult::error(
        "sandbox_unavailable",
        format!(
            "Sandbox is unavailable: {}. The command was not run and was not retried on the host.",
            reason.into()
        ),
    )
}

fn sandbox_error(error: SandboxError) -> ToolResult {
    match error {
        SandboxError::Unavailable { policy, reasons } => ToolResult::error(
            "sandbox_unavailable",
            format!(
                "Sandbox is unavailable for `{policy}`: {}. The command was not run and was not retried on the host.",
                reasons.join("; ")
            ),
        ),
        SandboxError::PolicyViolation { reason } => ToolResult::error(
            "sandbox_policy_violation",
            format!("Sandbox policy violation: {reason}"),
        ),
        SandboxError::SpawnFailed { program, source } => ToolResult::error(
            "sandbox_spawn_failed",
            format!("Sandboxed spawn of `{program}` failed: {source}"),
        ),
        SandboxError::Timeout { timeout_ms } => ToolResult::error(
            "sandbox_timeout",
            format!("Sandboxed command exceeded its {timeout_ms} ms deadline and was killed."),
        ),
        SandboxError::Io(error) => ToolResult::error(
            "sandbox_io_error",
            format!("Sandbox I/O failed: {error}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use witcode_sandbox::{Enforcement, FakeProvider, SandboxProviderCapabilities};

    fn context(root: &Path, world: Arc<ExecutionWorld>) -> ToolContext {
        let pipeline = Arc::new(crate::types::FilePipeline::new(root).unwrap());
        ToolContext::new("sess", pipeline, root.join("artifacts")).with_sandbox(world)
    }

    fn world() -> Arc<ExecutionWorld> {
        Arc::new(ExecutionWorld::new(Arc::new(
            FakeProvider::workspace_write(),
        )))
    }

    #[cfg(windows)]
    fn echo_argv(marker: &str) -> Vec<String> {
        vec!["cmd".into(), "/C".into(), "echo".into(), marker.into()]
    }

    #[cfg(not(windows))]
    fn echo_argv(marker: &str) -> Vec<String> {
        vec!["echo".into(), marker.into()]
    }

    #[cfg(windows)]
    fn marker_argv(marker: &Path) -> Vec<String> {
        vec![
            "cmd".into(),
            "/C".into(),
            "mkdir".into(),
            marker.display().to_string(),
        ]
    }

    #[cfg(not(windows))]
    fn marker_argv(marker: &Path) -> Vec<String> {
        vec!["mkdir".into(), marker.display().to_string()]
    }

    #[test]
    fn spec_requires_argv_and_mode() {
        let tool = SandboxExecTool::new();
        let spec = tool.spec();
        assert_eq!(spec.name, SANDBOX_EXEC_TOOL);
        assert_eq!(spec.risk_level, RiskLevel::High);
        assert_eq!(spec.side_effect_scope, SideEffectScope::System);
        assert!(!spec.read_only);
        let required = spec.input_schema["required"].as_array().unwrap();
        assert!(required.iter().any(|value| value == "argv"));
        assert!(required.iter().any(|value| value == "mode"));
    }

    #[test]
    fn arguments_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path(), world());
        let tool = SandboxExecTool::new();
        for args in [
            json!({}),
            json!({"mode": "workspace_write"}),
            json!({"argv": [], "mode": "workspace_write"}),
            json!({"argv": ["echo"], "mode": "nope"}),
            json!({"argv": ["echo", 1], "mode": "workspace_write"}),
            json!({"argv": [""], "mode": "workspace_write"}),
            json!({"argv": ["echo"], "mode": "workspace_write", "cwd": 7}),
            json!({"argv": ["echo"], "mode": "workspace_write", "timeout_ms": 0}),
            json!({"argv": ["echo"], "mode": "workspace_write", "timeout_ms": "soon"}),
        ] {
            let result = tool.execute(&mut ctx, args.clone());
            assert_eq!(
                result.code.as_deref(),
                Some("invalid_args"),
                "args should be invalid: {args}; got {result:?}"
            );
        }
    }

    #[test]
    fn unavailable_sandbox_does_not_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned-marker");
        let provider =
            FakeProvider::workspace_write().with_unavailable_reasons(["no provider in this test"]);
        let mut ctx = context(
            dir.path(),
            Arc::new(ExecutionWorld::new(Arc::new(provider))),
        );
        let result = SandboxExecTool::new().execute(
            &mut ctx,
            json!({
                "argv": marker_argv(&marker),
                "mode": "workspace_write"
            }),
        );
        assert_eq!(result.code.as_deref(), Some("sandbox_unavailable"));
        assert!(!marker.exists());
    }

    #[test]
    fn danger_full_access_runs_even_when_provider_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("danger-marker");
        let provider =
            FakeProvider::workspace_write().with_unavailable_reasons(["confined mode unavailable"]);
        let mut ctx = context(
            dir.path(),
            Arc::new(ExecutionWorld::new(Arc::new(provider))),
        );
        let result = SandboxExecTool::new().execute(
            &mut ctx,
            json!({
                "argv": marker_argv(&marker),
                "mode": "danger_full_access"
            }),
        );
        assert!(!result.is_error(), "{result:?}");
        assert!(marker.exists());
        assert!(result.summary.contains("danger-full-access"));
    }

    #[test]
    fn workspace_write_runs_and_reports_enforcement() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path(), world());
        let result = SandboxExecTool::new().execute(
            &mut ctx,
            json!({
                "argv": echo_argv("sandbox-marker"),
                "mode": "workspace_write"
            }),
        );
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
        assert!(result
            .body
            .as_deref()
            .unwrap_or_default()
            .contains("sandbox-marker"));
        assert!(result.summary.contains("workspace-write"));
        assert!(result.summary.contains("enforcement: full"));
    }

    #[test]
    fn read_only_rejects_external_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path(), world());
        let result = SandboxExecTool::new().execute(
            &mut ctx,
            json!({
                "argv": echo_argv("x"),
                "mode": "read_only",
                "cwd": outside.path().to_string_lossy()
            }),
        );
        assert_eq!(result.code.as_deref(), Some("sandbox_cwd_denied"));
    }

    #[test]
    fn danger_full_access_allows_external_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path(), world());
        let result = SandboxExecTool::new().execute(
            &mut ctx,
            json!({
                "argv": echo_argv("outside"),
                "mode": "danger_full_access",
                "cwd": outside.path().to_string_lossy()
            }),
        );
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
    }

    #[test]
    fn shell_exec_routes_through_the_sandbox_when_attached() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path(), world());
        let result = crate::ToolRegistry::with_builtins().execute(
            "shell_exec",
            &mut ctx,
            json!({"command": "echo sandbox-shell-marker"}),
        );
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
        assert!(
            result.summary.contains("Ran command in sandbox"),
            "{}",
            result.summary
        );
        assert!(result
            .body
            .as_deref()
            .unwrap_or_default()
            .contains("sandbox-shell-marker"));
    }

    #[test]
    fn shell_exec_does_not_fall_back_to_pty_when_sandbox_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("pty-fallback-marker");
        let command = format!("mkdir \"{}\"", marker.display());

        let provider = FakeProvider::workspace_write()
            .with_unavailable_reasons(["sandbox unavailable in this test"]);
        let shell = Arc::new(crate::shell::ShellManager::new(
            dir.path(),
            dir.path().join("artifacts"),
        ));
        let mut ctx = context(
            dir.path(),
            Arc::new(ExecutionWorld::new(Arc::new(provider))),
        )
        .with_shell(shell);

        let result = crate::ToolRegistry::with_builtins().execute(
            "shell_exec",
            &mut ctx,
            json!({"command": command}),
        );
        assert_eq!(result.code.as_deref(), Some("sandbox_unavailable"));
        assert!(!marker.exists(), "must not fall back to the host PTY");
    }

    #[test]
    fn partial_enforcement_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let capabilities = SandboxProviderCapabilities {
            write_isolation: true,
            read_isolation: false,
            network_isolation: false,
            requires_admin_setup: false,
            enforcement: Enforcement::Partial,
            degraded_reasons: Vec::new(),
        };
        let provider = FakeProvider::new("fake-partial", capabilities);
        let mut ctx = context(
            dir.path(),
            Arc::new(ExecutionWorld::new(Arc::new(provider))),
        );
        let result = SandboxExecTool::new().execute(
            &mut ctx,
            json!({
                "argv": echo_argv("partial"),
                "mode": "read_only"
            }),
        );
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
        assert!(result.summary.contains("enforcement: partial"));
        assert!(result.summary.contains("partial"));
    }
}

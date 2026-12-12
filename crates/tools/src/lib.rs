//! WitCode built-in tools (P7).
//!
//! Contract: `data/decisions/0007-p7-tools-contract.md`.
//!
//! - [`types`]: observation contract, tool metadata, execution context and the
//!   session read ledger;
//! - [`fs`]: file tools (read/write/edit/patch/glob/grep);
//! - [`shell`]: PTY shell manager and shell tools
//!   (shell_exec/write_stdin/shell_kill/shell_recall);
//! - [`ToolRegistry`]: name → tool lookup and built-in registration.
//!
//! Tools are synchronous and return [`ToolResult`] observations; they never
//! build role messages. All writes go through
//! [`witcode_core::fs_pipeline::FilePipeline`].

pub mod fs;
pub mod memory;
pub mod sandbox;
pub mod shell;
pub mod types;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

pub use memory::{
    MemorySink, MemorySinkError, MemoryWriteInput, MemoryWriteKind, MemoryWriteReceipt,
    MemoryWriteScope, MemoryWriteTool, MEMORY_WRITE_TOOL,
};
pub use sandbox::{DEFAULT_SANDBOX_TIMEOUT_MS, MAX_SANDBOX_TIMEOUT_MS, SANDBOX_EXEC_TOOL};
pub use shell::{
    ShellChunk, ShellError, ShellFlavor, ShellManager, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_TIMEOUT_MS,
};
pub use types::{
    ExternalWriteGate, FilePipeline, FileSnapshot, FileState, FileVersion, FsError, OutputSafety,
    ReadRecord, RiskLevel, SideEffectScope, StaleRead, StaleReadKind, Tool, ToolContext,
    ToolResult, ToolSpec, ToolStatus, WriteIntent, WriteIntentHook, WriteOutcome, WriteRequest,
    WriteTarget,
};

/// Registry of built-in and contributed tools.
///
/// Registration is deterministic (BTreeMap keyed by name); duplicate names are
/// rejected rather than silently shadowed. Execution of an unknown tool yields
/// an error observation, never a panic.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a registry with all built-in file and shell tools registered.
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register_builtin_fs_tools();
        registry.register_builtin_shell_tools();
        registry.register_builtin_sandbox_tools();
        registry
    }

    /// Registers a tool, rejecting duplicate names.
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<(), RegistryError> {
        let name = tool.spec().name.clone();
        if self.tools.contains_key(&name) {
            return Err(RegistryError::DuplicateTool { name });
        }
        self.tools.insert(name, tool);
        Ok(())
    }

    /// Registers all built-in file tools.
    pub fn register_builtin_fs_tools(&mut self) {
        for tool in fs::builtin_tools() {
            // Built-ins have unique static names; ignore impossible duplicates.
            let _ = self.register(tool);
        }
    }

    /// Registers all built-in shell tools.
    ///
    /// Registration does not require a [`ShellManager`]; the manager is
    /// supplied per call through [`ToolContext::shell`].
    pub fn register_builtin_shell_tools(&mut self) {
        for tool in shell::tools::builtin_tools() {
            // Built-ins have unique static names; ignore impossible duplicates.
            let _ = self.register(tool);
        }
    }

    /// Registers the built-in sandboxed command runner.
    pub fn register_builtin_sandbox_tools(&mut self) {
        let _ = self.register(Arc::new(sandbox::SandboxExecTool::new()));
    }

    /// Looks up a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Returns specs of all registered tools, sorted by name.
    pub fn list(&self) -> Vec<ToolSpec> {
        self.tools
            .values()
            .map(|tool| tool.spec().clone())
            .collect()
    }

    /// Returns tool names, sorted.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// True when no tool is registered.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Executes a tool by name and returns an observation.
    pub fn execute(&self, name: &str, ctx: &mut ToolContext, args: Value) -> ToolResult {
        match self.tools.get(name).cloned() {
            Some(tool) => tool.execute(ctx, args),
            None => ToolResult::error(
                "unknown_tool",
                format!(
                    "Unknown tool `{name}`. Available tools: {}",
                    self.names().join(", ")
                ),
            ),
        }
    }
}

/// Registry failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// A tool with the same name is already registered.
    #[error("tool `{name}` is already registered")]
    DuplicateTool {
        /// Duplicate name.
        name: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_sorted_and_unique() {
        let registry = ToolRegistry::with_builtins();
        assert_eq!(
            registry.names(),
            vec![
                "edit".to_owned(),
                "glob".to_owned(),
                "grep".to_owned(),
                "patch".to_owned(),
                "read_file".to_owned(),
                "sandbox_exec".to_owned(),
                "shell_exec".to_owned(),
                "shell_kill".to_owned(),
                "shell_recall".to_owned(),
                "write_file".to_owned(),
                "write_stdin".to_owned(),
            ]
        );
        let specs = registry.list();
        assert_eq!(specs.len(), 11);
        assert!(specs.iter().all(|spec| !spec.name.is_empty()));
    }

    #[test]
    fn duplicate_registration_is_rejected() {
        let mut registry = ToolRegistry::new();
        let mut builtins = fs::builtin_tools();
        let tool = builtins.remove(0);
        registry.register(tool.clone()).unwrap();
        let error = registry.register(tool).unwrap_err();
        assert!(matches!(error, RegistryError::DuplicateTool { .. }));
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn unknown_tool_is_an_error_observation() {
        let dir = tempfile::tempdir().unwrap();
        let pipeline = Arc::new(FilePipeline::new(dir.path()).unwrap());
        let mut ctx = ToolContext::new("sess", pipeline, dir.path().join("artifacts"));
        let result = ToolRegistry::new().execute("nope", &mut ctx, serde_json::json!({}));
        assert!(result.is_error());
        assert_eq!(result.code.as_deref(), Some("unknown_tool"));
    }
}

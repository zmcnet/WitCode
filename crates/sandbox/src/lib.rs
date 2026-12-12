//! WitCode sandbox contract and execution world (P10).
//!
//! Contract: `data/decisions/0010-p10-sandbox-contract.md`; `SPEC-v2.md` §7.
//!
//! The crate separates three concerns:
//!
//! - [`types`] carries the per-call policy and the provider's honest
//!   capabilities;
//! - [`SandboxProvider::confine`] validates argv/policy/cwd and returns the argv
//!   to execute;
//! - [`SandboxProvider::execute_confined`] owns process creation, timeouts and
//!   output capture for confined modes;
//! - [`ExecutionWorld::run`] performs capability matching and delegates to the
//!   provider. A provider without an execution backend fails closed; the host
//!   process API is never used as a silent fallback.
//! - [`ExecutionWorld::spawn_streaming`] returns a [`SandboxChild`] with piped
//!   stdin/stdout/stderr for long-lived confined processes. It rejects the
//!   `danger-full-access` escape hatch and never host-spawns.
//!
//! Missing capabilities fail closed: [`SandboxError::Unavailable`] is returned
//! before any process exists. [`SandboxMode::DangerFullAccess`] is the only
//! explicit bypass and always runs the original argv.

pub mod error;
pub mod execution;
pub mod provider;
pub mod streaming;
pub mod types;
#[cfg(windows)]
pub mod windows;

pub use error::SandboxError;
pub use execution::{
    ExecOutcome, ExecutionWorld, DEFAULT_MAX_OUTPUT_BYTES, NO_EXECUTION_BACKEND_REASON,
};
pub use provider::{
    capability_check, effective_degraded_reasons, FakeProvider, SandboxProvider,
    PARTIAL_ENFORCEMENT_DEGRADED_REASON, READ_ISOLATION_DEGRADED_REASON,
};
pub use streaming::{SandboxChild, SandboxStderr, SandboxStdin, SandboxStdout};
pub use types::{
    ConfinedArgv, Enforcement, NetworkPolicy, SandboxMode, SandboxPolicy,
    SandboxProviderCapabilities,
};
#[cfg(windows)]
pub use windows::WindowsSandboxProvider;

/// Current crate name, kept for workspace smoke tests.
pub const CRATE_NAME: &str = "witcode-sandbox";

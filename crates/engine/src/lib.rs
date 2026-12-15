//! WitCode host orchestration (H1, decision 0014 §5).
//!
//! The engine stitches the P5–P13 building blocks into one usable turn loop:
//! it reads the session log, derives provider messages, calls the model,
//! evaluates approvals, executes tools through the registry, records usage and
//! keeps context/budget state per session.
//!
//! Boundaries:
//!
//! - the engine only appends session events; projection/broadcast is the
//!   host's [`SessionLog`] implementation;
//! - model adapters, the approval service and budget limits are constructed by
//!   the host and passed in through [`EngineConfig`];
//! - H1 runs `complete()` only (no streaming) and does not call L2/L3; L0
//!   offload and L1 tool-result clearing are applied.

mod config;
mod engine;
mod error;
mod log;
pub mod memory;
pub mod partner;
pub mod stream;

pub use config::EngineConfig;
pub use engine::{Engine, TurnOutcome, TurnTermination};
pub use error::EngineError;
pub use log::SessionLog;
pub use memory::{
    ExtractMode, MemoryRuntime, ProviderEmbedder, RuntimeMemorySink, EMBEDDING_FALLBACK_REASON,
    PROVIDER_EMBEDDER_VERSION,
};
pub use partner::{
    builtin_partner_profiles, builtin_partner_registry, profile_digest, LlmPartnerCaller,
};
pub use stream::StreamSink;

#[cfg(test)]
mod tests;

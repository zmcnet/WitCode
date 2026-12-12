//! Read-only projection protocol (decision 0004).
//!
//! The session event log is the only source of truth. [`ProjectionHub`]
//! folds an event slice into the UI-facing [`ProjectionState`], emits
//! [`Snapshot`]/[`Delta`] messages, and can start a new generation with
//! [`ProjectionHub::resync`]. [`ProjectionClient`] implements the hard client
//! rules from decision 0004 §3 and is the reference used by the desktop UI and
//! its tests.
//!
//! Wire shape:
//!
//! - `{"type":"snapshot","gen":1,"rev":0,"state":{...}}`
//! - `{"type":"delta","gen":1,"base_rev":0,"patch":[...]}`
//! - `{"type":"resync_required","gen":1,"reason":"..."}`
//!
//! Patch operations are RFC 6902 and are serialised as a plain JSON array.

mod client;
mod error;
mod hub;
mod protocol;
mod state;

pub use client::{ApplyOutcome, ProjectionClient};
pub use error::ProjectionError;
pub use hub::ProjectionHub;
pub use json_patch::PatchOperation;
pub use protocol::{Delta, ProjectionMessage, Snapshot, UserIntent, MAX_USER_MESSAGE_CHARS};
pub use state::{ProjectedMessage, ProjectionState, ProjectionStatus};

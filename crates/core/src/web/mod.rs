//! Read-only local web share (P15 decision 0017 §8; P19 Web client).
//!
//! One [`ReadOnlyShare`] owns at most one localhost HTTP server:
//!
//! - binds `127.0.0.1:0` (random port) and stores a 32-byte random token;
//! - `GET /share/<token>/<session_id>/` serves the built React client when a
//!   Vite build is discoverable (`ui/dist/web.html`), otherwise the legacy
//!   self-contained HTML page;
//! - `GET /share/<token>/<session_id>/api/session` returns the projection JSON;
//! - `GET /share/<token>/<session_id>/assets/<hashed-file>` serves the built
//!   client's assets, with the same token/session gate;
//! - every other route/method is rejected (405 for non-GET, 404 otherwise);
//! - there is no intent/execute endpoint: the share is read-only by shape;
//! - the token is compared before the session id, so a wrong token never
//!   reveals whether a session exists.
//!
//! The legacy page is self-contained (no scripts, no external links). The
//! built client is same-origin only and gets a CSP that allows its own module
//! and style assets, never network connections outside the share origin.

mod assets;
mod page;
mod share;

pub use assets::{ShareAssets, WEB_DIST_ENV, WEB_INDEX_FILE};
pub use page::{render_session_html, render_session_json, EXECUTION_LOCATION};
pub use share::{ReadOnlyShare, ShareContent, ShareError, ShareInfo, ShareMessage, ShareStatus};

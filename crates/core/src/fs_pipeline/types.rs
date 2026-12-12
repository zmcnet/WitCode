//! Public data types for the file pipeline.
//!
//! The shapes mirror `data/decisions/0007-p7-tools-contract.md` §3/§4.

use std::fmt;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The UTF-8 byte order mark.
pub(crate) const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// A content-addressed snapshot version of a file.
///
/// Any change to modification time, size or content hash makes the version
/// stale. The hash is the lowercase hex SHA-256 of the raw file bytes
/// (including a UTF-8 BOM when present).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVersion {
    /// Modification time in milliseconds since the Unix epoch.
    pub mtime_ms: i64,
    /// File size in bytes.
    pub size: u64,
    /// Lowercase hex SHA-256 of the raw file bytes.
    pub sha256: String,
}

impl FileVersion {
    /// True when both versions describe the same bytes, ignoring mtime.
    pub fn same_content(&self, other: &Self) -> bool {
        self.size == other.size && self.sha256 == other.sha256
    }
}

impl fmt::Display for FileVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "mtime_ms={} size={} sha256={}",
            self.mtime_ms, self.size, self.sha256
        )
    }
}

/// Dominant line ending of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eol {
    /// Unix line feed (`\n`).
    Lf,
    /// Windows carriage return + line feed (`\r\n`).
    Crlf,
}

impl Eol {
    /// Stable lowercase name (`"lf"` / `"crlf"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "lf",
            Self::Crlf => "crlf",
        }
    }

    /// The actual line ending sequence.
    pub fn sequence(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }

    /// Detects the dominant line ending in `text`.
    ///
    /// Ties favour [`Eol::Crlf`] only when at least one CRLF is present;
    /// otherwise [`Eol::Lf`] is returned.
    pub fn detect(text: &str) -> Self {
        let bytes = text.as_bytes();
        let crlf = bytes.windows(2).filter(|pair| *pair == b"\r\n").count();
        let lf = bytes.iter().filter(|byte| **byte == b'\n').count();
        let lone_lf = lf - crlf;
        if crlf > 0 && crlf >= lone_lf {
            Self::Crlf
        } else {
            Self::Lf
        }
    }
}

/// A decoded, line-ending-normalised view of a file.
///
/// `text` never contains a BOM and always uses `\n` line endings; the original
/// encoding details are captured by `bom` and `eol` so they can be preserved on
/// write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSnapshot {
    /// Decoded text without BOM and with `\n` line endings.
    pub text: String,
    /// Version of the raw bytes that were read.
    pub version: FileVersion,
    /// Whether the file started with a UTF-8 BOM.
    pub bom: bool,
    /// Dominant original line ending.
    pub eol: Eol,
}

/// A request to create or overwrite a file through the pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRequest {
    /// Path relative to the workspace root, or an absolute path inside it.
    pub path: PathBuf,
    /// New logical content. CRLF sequences are normalised to LF before the
    /// requested line ending is applied.
    pub new_text: String,
    /// Version observed by the caller. Required when the file already exists;
    /// a missing value on an existing file is rejected as a stale read.
    pub expected: Option<FileVersion>,
    /// Allow creating the file when it does not exist.
    pub create: bool,
    /// Keep the original UTF-8 BOM (ignored for new files).
    pub preserve_bom: bool,
    /// Keep the original LF/CRLF style (new files default to LF).
    pub preserve_eol: bool,
}

/// A resolved write target, inside or outside the workspace.
///
/// Produced by [`crate::fs_pipeline::FilePipeline::resolve_write_target`].
/// External targets still need an [`crate::fs_pipeline::ExternalWriteGate`]
/// before the pipeline will write them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteTarget {
    /// Canonical (or canonical-prefix + missing suffix) on-disk path.
    pub path: PathBuf,
    /// Whether every requested component already existed.
    pub existed: bool,
    /// True when the target lies outside the workspace root.
    pub external: bool,
}

/// Result of a successful [`crate::fs_pipeline::FilePipeline::write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcome {
    /// Unified diff from the previous content to the new content.
    pub diff: String,
    /// Version of the file after the write.
    pub version: FileVersion,
    /// Non-fatal diagnostics (empty by default).
    pub warnings: Vec<String>,
}

pub(crate) struct ParsedContent {
    pub bom: bool,
    pub eol: Eol,
    pub text: String,
    pub mixed_eol: bool,
}

/// Splits a BOM, decodes UTF-8 and normalises line endings.
pub(crate) fn parse_bytes(
    bytes: &[u8],
    path: &std::path::Path,
) -> Result<ParsedContent, super::FsError> {
    let (bom, body) = if bytes.starts_with(UTF8_BOM) {
        (true, &bytes[UTF8_BOM.len()..])
    } else {
        (false, bytes)
    };
    let raw = std::str::from_utf8(body).map_err(|_| super::FsError::InvalidUtf8 {
        path: path.to_path_buf(),
    })?;
    Ok(ParsedContent {
        bom,
        eol: Eol::detect(raw),
        text: normalize_eol(raw),
        mixed_eol: has_mixed_eol(raw),
    })
}

/// Replaces CRLF with LF. Lone CR bytes are left untouched.
pub(crate) fn normalize_eol(text: &str) -> String {
    if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    }
}

/// Applies `eol` to text that is expected to be LF-normalised.
pub(crate) fn apply_eol(text: &str, eol: Eol) -> String {
    match eol {
        Eol::Lf => text.to_string(),
        Eol::Crlf => text.replace('\n', "\r\n"),
    }
}

fn has_mixed_eol(text: &str) -> bool {
    let bytes = text.as_bytes();
    let crlf = bytes.windows(2).filter(|pair| *pair == b"\r\n").count();
    let lf = bytes.iter().filter(|byte| **byte == b'\n').count();
    crlf > 0 && lf > crlf
}

/// Milliseconds since the Unix epoch, negative for timestamps before it.
pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    let Ok(modified) = meta.modified() else {
        return 0;
    };
    match modified.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
        Err(err) => {
            let before = err.duration();
            let millis = i64::try_from(before.as_millis()).unwrap_or(i64::MAX);
            -millis
        }
    }
}

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// A version built from a file handle's metadata and the bytes read from it.
pub(crate) fn version_from_meta(meta: &std::fs::Metadata, bytes: &[u8]) -> FileVersion {
    FileVersion {
        mtime_ms: mtime_ms(meta),
        size: bytes.len() as u64,
        sha256: sha256_hex(bytes),
    }
}

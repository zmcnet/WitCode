//! Content-addressed artifact storage and `artifact://` references (P12).
//!
//! Contract: `data/decisions/0012-p12-context-contract.md` §6.
//!
//! Artifacts are stored below `<root>/<session_id>/<sha256-hex>`. The reference
//! URI is `artifact://<session>/<id>` with an optional 1-based inclusive line
//! range `#Lx-Ly`. The id is the lowercase hex SHA-256 of the bytes, so equal
//! content is deduplicated across a session.
//!
//! Invalid references and out-of-range reads are explicit errors: recall never
//! silently returns an empty buffer.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::context::ContextError;

/// Prefix of every artifact reference URI.
pub const ARTIFACT_SCHEME: &str = "artifact://";

/// A 1-based inclusive line range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LineRange {
    /// First line (1-based).
    pub start: usize,
    /// Last line (1-based, inclusive).
    pub end: usize,
}

impl LineRange {
    /// Creates a range; `start` must be at least 1 and `end >= start`.
    pub fn new(start: usize, end: usize) -> Result<Self, ContextError> {
        if start == 0 || end < start {
            return Err(ContextError::InvalidLineRange { start, end });
        }
        Ok(Self { start, end })
    }
}

/// Canonical artifact pointer.
///
/// The identity is `(session, id)`; `line_range` is an optional pointer into
/// the artifact. `put` returns a full-artifact reference (no range).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// Session owning the artifact.
    pub session: String,
    /// Lowercase SHA-256 hex of the full content.
    pub id: String,
    /// Optional 1-based inclusive line range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_range: Option<LineRange>,
}

impl ArtifactRef {
    /// Builds a full-artifact reference. Validation happens in [`ArtifactStore`]
    /// and [`parse_ref`].
    pub fn new(session: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            session: session.into(),
            id: id.into(),
            line_range: None,
        }
    }

    /// Returns a copy pointing at the given line range.
    pub fn with_line_range(&self, start: usize, end: usize) -> Result<Self, ContextError> {
        let mut next = self.clone();
        next.line_range = Some(LineRange::new(start, end)?);
        Ok(next)
    }

    /// Returns a copy without a line range.
    pub fn full(&self) -> Self {
        let mut next = self.clone();
        next.line_range = None;
        next
    }

    /// Canonical `artifact://<session>/<id>[#Lx-Ly]` URI.
    pub fn uri(&self) -> String {
        match self.line_range {
            Some(range) => format!(
                "{}{}/{}#L{}-L{}",
                ARTIFACT_SCHEME, self.session, self.id, range.start, range.end
            ),
            None => format!("{}{}/{}", ARTIFACT_SCHEME, self.session, self.id),
        }
    }

    /// Convenience alias for [`ArtifactRef::uri`].
    pub fn as_uri(&self) -> String {
        self.uri()
    }
}

impl std::fmt::Display for ArtifactRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.uri())
    }
}

/// Parses a canonical `artifact://<session>/<id>[#Lx-Ly]` reference.
///
/// The session must be a safe single path component and the id must be 64
/// lowercase hex characters. A malformed range is rejected, never clamped.
pub fn parse_ref(s: &str) -> Result<ArtifactRef, ContextError> {
    let rest = s
        .strip_prefix(ARTIFACT_SCHEME)
        .ok_or_else(|| ContextError::InvalidRef(format!("missing {ARTIFACT_SCHEME}: {s}")))?;
    if rest.is_empty() {
        return Err(ContextError::InvalidRef("empty artifact path".to_owned()));
    }
    let (path, fragment) = match rest.split_once('#') {
        Some((path, fragment)) => {
            if fragment.contains('#') {
                return Err(ContextError::InvalidRef(format!(
                    "multiple fragments in {s}"
                )));
            }
            (path, Some(fragment))
        }
        None => (rest, None),
    };
    let (session, id) = path
        .split_once('/')
        .ok_or_else(|| ContextError::InvalidRef(format!("missing session/id separator in {s}")))?;
    if id.contains('/') {
        return Err(ContextError::InvalidRef(format!(
            "extra path component in {s}"
        )));
    }
    validate_session_id(session)?;
    validate_id(id)?;
    let line_range = match fragment {
        None => None,
        Some(fragment) => Some(parse_line_range(fragment)?),
    };
    Ok(ArtifactRef {
        session: session.to_owned(),
        id: id.to_owned(),
        line_range,
    })
}

fn parse_line_range(fragment: &str) -> Result<LineRange, ContextError> {
    let (left, right) = fragment
        .split_once('-')
        .ok_or_else(|| ContextError::InvalidRef(format!("invalid line range: #{fragment}")))?;
    let start = parse_line_number(left, fragment)?;
    let end = parse_line_number(right, fragment)?;
    LineRange::new(start, end)
}

fn parse_line_number(raw: &str, fragment: &str) -> Result<usize, ContextError> {
    let digits = raw
        .strip_prefix('L')
        .or_else(|| raw.strip_prefix('l'))
        .unwrap_or(raw);
    digits
        .parse::<usize>()
        .map_err(|_| ContextError::InvalidRef(format!("invalid line number in #{fragment}")))
}

/// Returns the lowercase SHA-256 hex digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Content-addressed artifact store rooted at an artifacts directory.
///
/// `root` is the base directory (`<data>/artifacts`); each session gets
/// `<root>/<session_id>/`.
#[derive(Debug, Clone)]
pub struct ArtifactStore {
    root: PathBuf,
}

impl ArtifactStore {
    /// Creates a store rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Store root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/<session_id>` after validating the session component.
    pub fn session_dir(&self, session_id: &str) -> Result<PathBuf, ContextError> {
        validate_session_id(session_id)?;
        Ok(self.root.join(session_id))
    }

    /// Persists `content` and returns its content-addressed reference.
    ///
    /// Existing identical content is deduplicated. The write is atomic: the
    /// bytes land in a temporary file first and are renamed into place.
    pub fn put(
        &self,
        session_id: &str,
        content: &[u8],
        media_type: &str,
    ) -> Result<ArtifactRef, ContextError> {
        if media_type.trim().is_empty() {
            return Err(ContextError::InvalidRef(
                "artifact media type must not be empty".to_owned(),
            ));
        }
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let reference = ArtifactRef::new(session_id, sha256_hex(content));
        let path = dir.join(&reference.id);
        if !path.exists() {
            let tmp = dir.join(format!(".tmp-{}", Uuid::now_v7()));
            {
                let mut file = File::create(&tmp)?;
                file.write_all(content)?;
                file.sync_all()?;
            }
            match fs::rename(&tmp, &path) {
                Ok(()) => {}
                Err(error) => {
                    let _ = fs::remove_file(&tmp);
                    // Another writer may have won the content-addressed race.
                    if !path.exists() {
                        return Err(ContextError::Io(error));
                    }
                }
            }
        }
        write_metadata(&dir, &reference, media_type, content.len())?;
        Ok(reference)
    }

    /// Byte length of the full artifact.
    pub fn len(&self, reference: &ArtifactRef) -> Result<usize, ContextError> {
        let path = self.artifact_path(reference)?;
        let meta = fs::metadata(&path).map_err(|error| map_not_found(&path, error))?;
        usize::try_from(meta.len()).map_err(|_| ContextError::ArtifactTooLarge(meta.len()))
    }

    /// Reads `len` bytes starting at `start`; byte offsets, not line numbers.
    pub fn get_range(
        &self,
        reference: &ArtifactRef,
        start: usize,
        len: usize,
    ) -> Result<Vec<u8>, ContextError> {
        let path = self.artifact_path(reference)?;
        let size = usize::try_from(
            fs::metadata(&path)
                .map_err(|error| map_not_found(&path, error))?
                .len(),
        )
        .map_err(|_| ContextError::ArtifactTooLarge(u64::MAX))?;
        let end = start
            .checked_add(len)
            .ok_or(ContextError::RangeOutOfBounds { start, len, size })?;
        if start > size || end > size {
            return Err(ContextError::RangeOutOfBounds { start, len, size });
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut file = File::open(&path).map_err(|error| map_not_found(&path, error))?;
        file.seek(SeekFrom::Start(u64::try_from(start).unwrap_or(u64::MAX)))?;
        let mut buffer = vec![0_u8; len];
        file.read_exact(&mut buffer)?;
        Ok(buffer)
    }

    /// Reads the whole artifact.
    pub fn get_all(&self, reference: &ArtifactRef) -> Result<Vec<u8>, ContextError> {
        let size = self.len(reference)?;
        self.get_range(reference, 0, size)
    }

    /// Reads a 1-based inclusive line range, preserving original line endings.
    pub fn get_lines(
        &self,
        reference: &ArtifactRef,
        start: usize,
        end: usize,
    ) -> Result<Vec<u8>, ContextError> {
        let range = LineRange::new(start, end)?;
        let bytes = self.get_all(reference)?;
        let spans = line_spans(&bytes);
        if range.start > spans.len() || range.end > spans.len() {
            return Err(ContextError::RangeOutOfBounds {
                start: range.start,
                len: range.end.saturating_sub(range.start).saturating_add(1),
                size: spans.len(),
            });
        }
        let mut out = Vec::new();
        for (line_start, line_end) in &spans[range.start - 1..range.end] {
            out.extend_from_slice(&bytes[*line_start..*line_end]);
        }
        Ok(out)
    }

    /// Recalls a reference: the line range when present, otherwise full bytes.
    pub fn recall(&self, reference: &ArtifactRef) -> Result<Vec<u8>, ContextError> {
        match reference.line_range {
            Some(range) => self.get_lines(reference, range.start, range.end),
            None => self.get_all(reference),
        }
    }

    /// Returns the stored media type, if metadata exists.
    pub fn media_type(&self, reference: &ArtifactRef) -> Result<Option<String>, ContextError> {
        let path = self.metadata_path(reference)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ContextError::Io(error)),
        };
        let meta: ArtifactMetadata = serde_json::from_slice(&bytes)?;
        Ok(Some(meta.media_type))
    }

    /// Resolves and validates the artifact content path.
    fn artifact_path(&self, reference: &ArtifactRef) -> Result<PathBuf, ContextError> {
        validate_session_id(&reference.session)?;
        validate_id(&reference.id)?;
        Ok(self.root.join(&reference.session).join(&reference.id))
    }

    fn metadata_path(&self, reference: &ArtifactRef) -> Result<PathBuf, ContextError> {
        validate_session_id(&reference.session)?;
        validate_id(&reference.id)?;
        Ok(self
            .root
            .join(&reference.session)
            .join(format!("{}.meta.json", reference.id)))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ArtifactMetadata {
    id: String,
    media_type: String,
    byte_len: usize,
    created_at: String,
}

fn write_metadata(
    dir: &Path,
    reference: &ArtifactRef,
    media_type: &str,
    byte_len: usize,
) -> Result<(), ContextError> {
    let path = dir.join(format!("{}.meta.json", reference.id));
    if path.exists() {
        return Ok(());
    }
    let meta = ArtifactMetadata {
        id: reference.id.clone(),
        media_type: media_type.to_owned(),
        byte_len,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let bytes = serde_json::to_vec_pretty(&meta)?;
    let tmp = dir.join(format!(".tmp-meta-{}", Uuid::now_v7()));
    {
        let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    match fs::rename(&tmp, &path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            if path.exists() {
                Ok(())
            } else {
                Err(ContextError::Io(error))
            }
        }
    }
}

fn map_not_found(path: &Path, error: std::io::Error) -> ContextError {
    if error.kind() == std::io::ErrorKind::NotFound {
        ContextError::ArtifactNotFound(path.display().to_string())
    } else {
        ContextError::Io(error)
    }
}

/// Byte spans of 1-based lines; each span includes its trailing `\n` when
/// present. A trailing newline does not create an extra empty line.
fn line_spans(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            spans.push((start, index + 1));
            start = index + 1;
        }
    }
    if start < bytes.len() {
        spans.push((start, bytes.len()));
    }
    spans
}

/// Validates a session id as one safe path component.
///
/// Production session ids are UUIDs; this weaker check still accepts test
/// fixtures while rejecting separators, drive prefixes, dot components and
/// Windows reserved device names.
fn validate_session_id(session_id: &str) -> Result<(), ContextError> {
    let valid = !session_id.is_empty()
        && session_id.len() <= 128
        && session_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        && !is_windows_reserved(session_id);
    if valid {
        Ok(())
    } else {
        Err(ContextError::InvalidSessionId(session_id.to_owned()))
    }
}

fn is_windows_reserved(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit() && suffix != "0"
            })
}

fn validate_id(id: &str) -> Result<(), ContextError> {
    let valid = id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if valid {
        Ok(())
    } else {
        Err(ContextError::InvalidRef(format!(
            "artifact id must be 64 lowercase hex characters: {id}"
        )))
    }
}

#[cfg(test)]
mod recall_tests {
    use super::*;

    const SESSION: &str = "0199c0f0-0000-7000-8000-00000000e12a";

    #[test]
    fn parse_ref_roundtrips_full_and_line_pointers() {
        let id = "a".repeat(64);
        let full = parse_ref(&format!("artifact://{SESSION}/{id}")).expect("full ref");
        assert_eq!(full.session, SESSION);
        assert_eq!(full.id, id);
        assert!(full.line_range.is_none());
        assert_eq!(full.uri(), format!("artifact://{SESSION}/{id}"));

        let ranged = parse_ref(&format!("artifact://{SESSION}/{id}#L12-L34")).expect("ranged ref");
        assert_eq!(ranged.line_range, Some(LineRange::new(12, 34).unwrap()));
        assert_eq!(ranged.uri(), format!("artifact://{SESSION}/{id}#L12-L34"));
    }

    #[test]
    fn parse_ref_rejects_invalid_shapes() {
        let id = "b".repeat(64);
        for raw in [
            "artifact://".to_owned(),
            format!("http://{SESSION}/{id}"),
            format!("artifact://{SESSION}"),
            format!("artifact://{SESSION}/{id}/extra"),
            format!("artifact://{SESSION}/{id}#L0-L2"),
            format!("artifact://{SESSION}/{id}#L3-L2"),
            format!("artifact://{SESSION}/{id}#L1"),
            format!("artifact://{SESSION}/{id}#X1-L2"),
            format!("artifact://{SESSION}/{}", "A".repeat(64)),
            "artifact://../deadbeef".to_owned(),
            "artifact://con/deadbeef".to_owned(),
        ] {
            assert!(parse_ref(&raw).is_err(), "should reject {raw}");
        }
    }

    #[test]
    fn store_deduplicates_and_reads_byte_ranges() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        let content = b"alpha\nbeta\ngamma\n";
        let first = store
            .put(SESSION, content, "text/plain")
            .expect("first put");
        let second = store
            .put(SESSION, content, "text/plain")
            .expect("dedupe put");
        assert_eq!(first, second);
        assert_eq!(store.len(&first).unwrap(), content.len());
        assert_eq!(store.get_all(&first).unwrap(), content);
        assert_eq!(store.get_range(&first, 6, 4).unwrap(), b"beta");
        assert_eq!(
            store.media_type(&first).unwrap().as_deref(),
            Some("text/plain")
        );
    }

    #[test]
    fn store_reads_line_ranges_and_rejects_bounds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        let content = b"one\r\ntwo\nthree";
        let reference = store.put(SESSION, content, "text/plain").unwrap();
        assert_eq!(store.get_lines(&reference, 1, 2).unwrap(), b"one\r\ntwo\n");
        assert_eq!(store.get_lines(&reference, 3, 3).unwrap(), b"three");
        assert!(store.get_lines(&reference, 4, 4).is_err());
        assert!(store.get_lines(&reference, 0, 1).is_err());
        assert!(store.get_range(&reference, 0, content.len() + 1).is_err());
        assert!(store.get_range(&reference, content.len() + 1, 0).is_err());

        let ranged = reference.with_line_range(1, 3).unwrap();
        assert_eq!(store.recall(&ranged).unwrap(), content);
        assert_eq!(store.recall(&reference).unwrap(), content);
    }

    #[test]
    fn missing_artifact_is_an_explicit_error() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        let reference = ArtifactRef::new(SESSION, "c".repeat(64));
        let error = store.get_all(&reference).expect_err("missing");
        assert!(matches!(error, ContextError::ArtifactNotFound(_)));
    }

    #[test]
    fn unsafe_session_ids_are_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = ArtifactStore::new(temp.path());
        for session in ["", "..", "../escape", "a/b", "C:", "con", "a b"] {
            assert!(
                store.put(session, b"x", "text/plain").is_err(),
                "should reject {session:?}"
            );
        }
    }
}

//! Static assets for the read-only Web client (P19, decision 0021 §2).
//!
//! The share prefers a built Vite client (`ui/dist/web.html` plus hashed
//! `assets/` files). Discovery is deliberately best-effort: if no valid build
//! is present the share keeps serving the legacy self-contained HTML page, so
//! a missing frontend build can never break an already working share.
//!
//! Asset names are restricted to one flat file under `assets/` with a safe
//! ASCII name and a known web content type. The token and session checks happen
//! in [`super::share`] before this module is reached.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Environment variable that pins the Web build directory.
pub const WEB_DIST_ENV: &str = "WITCODE_WEB_DIST";

/// Vite entry file emitted from `ui/web.html`.
pub const WEB_INDEX_FILE: &str = "web.html";

const MAX_INDEX_BYTES: u64 = 1_048_576;
const MAX_ASSET_BYTES: u64 = 8 * 1_048_576;
const MAX_ASSET_NAME_LEN: usize = 160;

/// Loaded, immutable Web client build.
#[derive(Debug, Clone)]
pub struct ShareAssets {
    index_html: Arc<str>,
    assets_dir: PathBuf,
}

impl ShareAssets {
    /// Loads `web.html` and its sibling `assets/` directory.
    ///
    /// Returns `None` for a missing, empty, oversized or malformed build. The
    /// caller then falls back to the legacy page.
    pub fn load(dir: impl AsRef<Path>) -> Option<Self> {
        let dir = dir.as_ref();
        let index_path = dir.join(WEB_INDEX_FILE);
        let index_meta = fs::metadata(&index_path).ok()?;
        if !index_meta.is_file() || index_meta.len() == 0 || index_meta.len() > MAX_INDEX_BYTES {
            return None;
        }
        let index_html = fs::read_to_string(&index_path).ok()?;
        if !index_html.contains("id=\"root\"") {
            return None;
        }
        let assets_dir = dir.join("assets");
        if !assets_dir.is_dir() {
            return None;
        }
        Some(Self {
            index_html: Arc::from(index_html),
            assets_dir,
        })
    }

    /// Finds a Web build relative to the running executable.
    ///
    /// `WITCODE_WEB_DIST` wins when set and valid. Candidates cover a Tauri
    /// resource directory, a macOS bundle and both Cargo layouts: the workspace
    /// `target/<profile>` and the excluded shell's `src-tauri/target/<profile>`.
    pub fn discover() -> Option<Self> {
        if let Some(dir) = std::env::var_os(WEB_DIST_ENV) {
            if let Some(assets) = Self::load(dir) {
                return Some(assets);
            }
        }
        let exe = std::env::current_exe().ok()?;
        Self::discover_in(exe.parent()?)
    }

    fn discover_in(exe_dir: &Path) -> Option<Self> {
        [
            exe_dir.join("ui").join("dist"),
            exe_dir.join("resources").join("ui").join("dist"),
            exe_dir.join("..").join("Resources").join("ui").join("dist"),
            exe_dir.join("..").join("..").join("ui").join("dist"),
            // `src-tauri` is excluded from the workspace, so its executable
            // lives under `src-tauri/target/<profile>`.
            exe_dir
                .join("..")
                .join("..")
                .join("..")
                .join("ui")
                .join("dist"),
        ]
        .iter()
        .find_map(Self::load)
    }

    /// Serves the built entry document for the share page route.
    pub(crate) fn index_html(&self) -> &str {
        self.index_html.as_ref()
    }

    /// Reads one hashed asset from `assets/`; `None` for anything unsafe or
    /// unsupported so the caller can answer 404.
    pub(crate) fn read_asset(&self, name: &str) -> Option<(&'static str, Vec<u8>)> {
        if !is_safe_asset_name(name) {
            return None;
        }
        let content_type = asset_content_type(name)?;
        let path = self.assets_dir.join(name);
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_ASSET_BYTES {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        Some((content_type, bytes))
    }
}

/// One flat file name with no separators, percent escapes or dot segments.
fn is_safe_asset_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_ASSET_NAME_LEN || name == "." || name == ".." {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '+')
        })
}

/// Content types Vite may emit for this client. HTML is intentionally absent:
/// only the entry document is served as markup.
fn asset_content_type(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    match extension.to_ascii_lowercase().as_str() {
        "js" | "mjs" => Some("text/javascript; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        "svg" => Some("image/svg+xml"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "ico" => Some("image/x-icon"),
        "woff" => Some("font/woff"),
        "woff2" => Some("font/woff2"),
        "ttf" => Some("font/ttf"),
        "json" | "map" => Some("application/json; charset=utf-8"),
        "txt" => Some("text/plain; charset=utf-8"),
        "wasm" => Some("application/wasm"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    fn build_dir() -> tempfile::TempDir {
        let temp = tempdir().expect("tempdir");
        fs::create_dir(temp.path().join("assets")).expect("assets dir");
        fs::write(
            temp.path().join(WEB_INDEX_FILE),
            "<!doctype html><html><body><div id=\"root\"></div><script type=\"module\" src=\"./assets/web-a1.js\"></script></body></html>",
        )
        .expect("web.html");
        fs::write(
            temp.path().join("assets/web-a1.js"),
            "console.log('witcode')",
        )
        .expect("asset");
        temp
    }

    #[test]
    fn loads_a_vite_build_and_serves_known_types() {
        let temp = build_dir();
        let assets = ShareAssets::load(temp.path()).expect("build loads");
        assert!(assets.index_html().contains("id=\"root\""));

        let (content_type, bytes) = assets.read_asset("web-a1.js").expect("js asset");
        assert_eq!(content_type, "text/javascript; charset=utf-8");
        assert_eq!(bytes, b"console.log('witcode')");
    }

    #[test]
    fn rejects_incomplete_builds() {
        let empty = tempdir().expect("tempdir");
        assert!(ShareAssets::load(empty.path()).is_none());

        let no_assets = tempdir().expect("tempdir");
        fs::write(
            no_assets.path().join(WEB_INDEX_FILE),
            "<div id=\"root\"></div>",
        )
        .expect("index");
        assert!(ShareAssets::load(no_assets.path()).is_none());

        let no_root = tempdir().expect("tempdir");
        fs::create_dir(no_root.path().join("assets")).expect("assets dir");
        fs::write(no_root.path().join(WEB_INDEX_FILE), "<html></html>").expect("index");
        assert!(ShareAssets::load(no_root.path()).is_none());
    }

    #[test]
    fn rejects_unsafe_names_and_unknown_extensions() {
        let temp = build_dir();
        let assets = ShareAssets::load(temp.path()).expect("build loads");
        for name in [
            "",
            ".",
            "..",
            "../web.html",
            "a/b.js",
            "a\\b.js",
            "%2e%2e%2fweb.html",
            ".hidden.js",
            "web-a1.html",
            "web-a1.exe",
        ] {
            assert!(assets.read_asset(name).is_none(), "must reject {name}");
        }
        assert!(assets.read_asset("missing.js").is_none());
    }

    #[test]
    fn discovers_the_cargo_target_layout() {
        let temp = tempdir().expect("tempdir");
        let dist = temp.path().join("ui").join("dist");
        fs::create_dir_all(dist.join("assets")).expect("dist dirs");
        fs::write(dist.join(WEB_INDEX_FILE), "<div id=\"root\"></div>").expect("index");
        let assets = ShareAssets::discover_in(temp.path()).expect("target layout");
        assert!(assets.index_html().contains("id=\"root\""));
    }

    #[test]
    fn discovers_the_excluded_tauri_target_layout() {
        let temp = tempdir().expect("tempdir");
        let dist = temp.path().join("ui").join("dist");
        fs::create_dir_all(dist.join("assets")).expect("dist dirs");
        fs::write(dist.join(WEB_INDEX_FILE), "<div id=\"root\"></div>").expect("index");
        let exe_dir = temp.path().join("src-tauri").join("target").join("debug");
        fs::create_dir_all(&exe_dir).expect("exe dir");
        let assets = ShareAssets::discover_in(&exe_dir).expect("tauri target layout");
        assert!(assets.index_html().contains("id=\"root\""));
    }
}

//! Canonical declaration digests.
//!
//! Contract: `data/decisions/0017-p15-plugin-ecosystem-web.md` §1.
//!
//! The digest binds trust and installation records to the **declaration
//! content**, not to incidental whitespace or key order. Canonical JSON sorts
//! object keys recursively, emits no whitespace and uses serde_json's number
//! formatting. The digest format on the wire is `sha256:<64 lowercase hex>`.

use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Prefix used by integrity and digest values.
pub const DIGEST_PREFIX: &str = "sha256:";

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn digest_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        write!(&mut output, "{byte:02x}").expect("writing to a String cannot fail");
    }
    output
}

/// Canonical JSON text with recursively sorted object keys and no whitespace.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut output = String::new();
    write_value(value, &mut output);
    output
}

/// `sha256:<hex>` digest of a JSON value's canonical form.
#[must_use]
pub fn canonical_digest(value: &Value) -> String {
    format!(
        "{DIGEST_PREFIX}{}",
        digest_hex(canonical_json(value).as_bytes())
    )
}

/// `sha256:<hex>` digest of a `plugin.json` text.
///
/// # Errors
///
/// Returns a serde error when the text is not valid JSON.
pub fn declaration_digest(json: &str) -> Result<String, serde_json::Error> {
    let value: Value = serde_json::from_str(json)?;
    Ok(canonical_digest(&value))
}

/// Normalizes `sha256:<hex>` to lowercase.
///
/// Returns `None` for other algorithms, wrong lengths or non-hex input.
#[must_use]
pub fn normalize_sha256(raw: &str) -> Option<String> {
    let hex = raw.trim().strip_prefix(DIGEST_PREFIX)?;
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut normalized = String::with_capacity(DIGEST_PREFIX.len() + 64);
    normalized.push_str(DIGEST_PREFIX);
    normalized.push_str(&hex.to_ascii_lowercase());
    Some(normalized)
}

fn write_value(value: &Value, output: &mut String) {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(true) => output.push_str("true"),
        Value::Bool(false) => output.push_str("false"),
        Value::Number(number) => output.push_str(&number.to_string()),
        Value::String(text) => {
            output.push_str(&serde_json::to_string(text).expect("strings always serialize"))
        }
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_value(item, output);
            }
            output.push(']');
        }
        Value::Object(map) => {
            output.push('{');
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(key).expect("object keys always serialize"));
                output.push(':');
                write_value(map.get(*key).expect("key came from the same map"), output);
            }
            output.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_keys_and_ignores_whitespace() {
        let left: Value = serde_json::from_str(r#"{"b":2,"a":{"d":4,"c":3}}"#).expect("json");
        let right: Value =
            serde_json::from_str("{\n  \"a\": {\n    \"c\": 3,\n    \"d\": 4\n  },\n  \"b\": 2\n}")
                .expect("json");
        assert_eq!(canonical_json(&left), r#"{"a":{"c":3,"d":4},"b":2}"#);
        assert_eq!(canonical_digest(&left), canonical_digest(&right));
        assert_eq!(
            declaration_digest(&left.to_string()).expect("digest"),
            canonical_digest(&left)
        );
    }

    #[test]
    fn digest_is_sha256_prefixed_and_stable() {
        let digest = canonical_digest(&json!({"name": "hello"}));
        assert_eq!(digest.len(), DIGEST_PREFIX.len() + 64);
        assert!(digest.starts_with("sha256:"));
        assert!(digest[7..].bytes().all(|byte| byte.is_ascii_hexdigit()));
        let upper_hex = digest[7..].to_uppercase();
        assert_eq!(
            normalize_sha256(&format!("sha256:{upper_hex}")),
            Some(digest)
        );
    }

    #[test]
    fn rejects_malformed_integrity_values() {
        assert!(normalize_sha256("sha256:xyz").is_none());
        assert!(normalize_sha256("sha512:00").is_none());
        assert!(normalize_sha256("").is_none());
    }
}

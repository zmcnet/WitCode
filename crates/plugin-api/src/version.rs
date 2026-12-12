//! 版本解析与宿主兼容性判断。
//!
//! v0 只支持两种 `extension.engines.witcode` 写法（decision 0003 §3）：
//! - 脱字符范围：`^MAJOR.MINOR.PATCH`
//! - 精确版本：`MAJOR.MINOR.PATCH`
//!
//! 其他写法一律视为格式错误，不做静默降级。

use std::fmt;

/// 三段式版本号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// 构造版本号。
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// 解析 `MAJOR.MINOR.PATCH`。
    pub fn parse(input: &str) -> Result<Self, VersionError> {
        parse_version(input)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl std::str::FromStr for Version {
    type Err = VersionError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        parse_version(input)
    }
}

/// 版本或版本范围格式错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionError {
    /// 单个版本号格式错误。
    InvalidVersion { input: String, reason: String },
    /// 引擎版本范围格式错误。
    InvalidRange { input: String, reason: String },
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidVersion { input, reason } => {
                write!(f, "invalid version {input:?}: {reason}")
            }
            Self::InvalidRange { input, reason } => {
                write!(f, "invalid version range {input:?}: {reason}")
            }
        }
    }
}

impl std::error::Error for VersionError {}

/// 解析 `MAJOR.MINOR.PATCH`，不接受预发布/构建元数据与省略段。
pub fn parse_version(input: &str) -> Result<Version, VersionError> {
    let parts: Vec<&str> = input.split('.').collect();
    if parts.len() != 3 {
        return Err(VersionError::InvalidVersion {
            input: input.to_string(),
            reason: "expected exactly MAJOR.MINOR.PATCH".to_string(),
        });
    }

    let major = parse_component(parts[0], input)?;
    let minor = parse_component(parts[1], input)?;
    let patch = parse_component(parts[2], input)?;
    Ok(Version::new(major, minor, patch))
}

fn parse_component(raw: &str, input: &str) -> Result<u64, VersionError> {
    if raw.is_empty() {
        return Err(VersionError::InvalidVersion {
            input: input.to_string(),
            reason: "version component is empty".to_string(),
        });
    }
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(VersionError::InvalidVersion {
            input: input.to_string(),
            reason: format!("version component {raw:?} is not numeric"),
        });
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return Err(VersionError::InvalidVersion {
            input: input.to_string(),
            reason: format!("version component {raw:?} has a leading zero"),
        });
    }
    raw.parse::<u64>()
        .map_err(|_| VersionError::InvalidVersion {
            input: input.to_string(),
            reason: format!("version component {raw:?} overflows u64"),
        })
}

/// v0 支持的引擎版本范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRange {
    /// 精确版本匹配。
    Exact(Version),
    /// 脱字符范围（npm/cargo 语义）。
    Caret(Version),
}

impl VersionRange {
    /// 解析 `^MAJOR.MINOR.PATCH` 或 `MAJOR.MINOR.PATCH`。
    pub fn parse(input: &str) -> Result<Self, VersionError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(VersionError::InvalidRange {
                input: input.to_string(),
                reason: "version range is empty".to_string(),
            });
        }

        if let Some(rest) = trimmed.strip_prefix('^') {
            let version = parse_version(rest).map_err(|error| VersionError::InvalidRange {
                input: input.to_string(),
                reason: format!("caret range requires MAJOR.MINOR.PATCH: {error}"),
            })?;
            Ok(Self::Caret(version))
        } else {
            let version = parse_version(trimmed).map_err(|error| VersionError::InvalidRange {
                input: input.to_string(),
                reason: format!("exact range requires MAJOR.MINOR.PATCH: {error}"),
            })?;
            Ok(Self::Exact(version))
        }
    }

    /// 判断宿主版本是否满足该范围。
    pub fn matches(self, host: &Version) -> bool {
        match self {
            Self::Exact(required) => *host == required,
            Self::Caret(required) => {
                if required.major > 0 {
                    host.major == required.major && host >= &required
                } else if required.minor > 0 {
                    host.major == 0 && host.minor == required.minor && host >= &required
                } else {
                    // ^0.0.P 只匹配精确的 0.0.P。
                    *host == required
                }
            }
        }
    }
}

/// 判断宿主版本是否满足清单声明的范围。
///
/// 格式错误返回 `Err`；调用方必须将其映射为清单 `Invalid`，不能当作兼容。
pub fn is_compatible(host: &Version, range: &str) -> Result<bool, VersionError> {
    Ok(VersionRange::parse(range)?.matches(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_three_part_versions() {
        assert_eq!(parse_version("0.1.0"), Ok(Version::new(0, 1, 0)));
        assert_eq!(parse_version("12.34.56"), Ok(Version::new(12, 34, 56)));
        assert_eq!("0.1.0".parse::<Version>(), Ok(Version::new(0, 1, 0)));
    }

    #[test]
    fn rejects_non_three_part_versions() {
        for input in [
            "", "1", "1.2", "1.2.3.4", "1..3", "1.x.3", "01.2.3", "1.2.-3",
        ] {
            assert!(
                parse_version(input).is_err(),
                "expected {input:?} to be rejected"
            );
        }
    }

    #[test]
    fn exact_ranges_match_only_the_same_version() {
        let host = Version::new(0, 1, 0);
        assert_eq!(is_compatible(&host, "0.1.0"), Ok(true));
        assert_eq!(is_compatible(&host, "0.1.1"), Ok(false));
        assert_eq!(is_compatible(&host, "1.0.0"), Ok(false));
    }

    #[test]
    fn caret_ranges_follow_zero_and_nonzero_semantics() {
        let host = Version::new(0, 1, 0);
        assert_eq!(is_compatible(&host, "^0.1.0"), Ok(true));
        assert_eq!(is_compatible(&host, "^0.1.9"), Ok(false));
        assert_eq!(is_compatible(&host, "^0.2.0"), Ok(false));

        let host = Version::new(1, 5, 2);
        assert_eq!(is_compatible(&host, "^1.2.3"), Ok(true));
        assert_eq!(is_compatible(&host, "^1.6.0"), Ok(false));
        assert_eq!(is_compatible(&host, "^2.0.0"), Ok(false));

        assert_eq!(is_compatible(&Version::new(0, 1, 5), "^0.1.0"), Ok(true));
        assert_eq!(is_compatible(&Version::new(0, 2, 0), "^0.1.0"), Ok(false));
        assert_eq!(is_compatible(&Version::new(0, 0, 3), "^0.0.3"), Ok(true));
        assert_eq!(is_compatible(&Version::new(0, 0, 4), "^0.0.3"), Ok(false));
    }

    #[test]
    fn rejects_unsupported_range_syntax() {
        let host = Version::new(0, 1, 0);
        for range in ["", "^", "~0.1.0", ">=0.1.0", "*", "0.1", "^0.1"] {
            assert!(
                is_compatible(&host, range).is_err(),
                "expected {range:?} to be rejected"
            );
        }
    }
}

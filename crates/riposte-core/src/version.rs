//! Pure semantic release version parsing, comparison, and validated release URLs.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Canonical GitHub repository slug hosting Riposte releases.
pub const RELEASE_REPO: &str = "zunh-dev/riposte";

/// Strictly validated Riposte release version (`major.minor.patch` or `major.minor.patch-rc.N`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReleaseVersion {
    /// Major version component.
    pub major: u64,
    /// Minor version component.
    pub minor: u64,
    /// Patch version component.
    pub patch: u64,
    /// Optional release candidate number (`-rc.<n>`).
    pub rc: Option<u64>,
}

fn parse_strict_num(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse::<u64>().ok()
}

impl ReleaseVersion {
    /// Parses a Riposte `SemVer` string with an optional single leading `v`
    /// (for example, `0.6.4`, `v0.7.0`, or `v0.7.0-rc.1`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let body = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let (core, rc) = match body.split_once('-') {
            Some((core, suffix)) => {
                let rc_num = suffix.strip_prefix("rc.").and_then(parse_strict_num)?;
                (core, Some(rc_num))
            }
            None => (body, None),
        };
        let mut parts = core.split('.');
        let major = parse_strict_num(parts.next()?)?;
        let minor = parse_strict_num(parts.next()?)?;
        let patch = parse_strict_num(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            rc,
        })
    }

    /// Returns `true` when this version is a release candidate (`-rc.N`).
    pub const fn is_prerelease(self) -> bool {
        self.rc.is_some()
    }

    /// Returns `true` when `self` should be offered as an upgrade over `current`.
    ///
    /// Stable installations ignore release candidates; pre-release installations see newer
    /// pre-releases and stable releases.
    pub fn is_newer_than(self, current: Self) -> bool {
        if self.is_prerelease() && !current.is_prerelease() {
            return false;
        }
        self > current
    }

    /// Returns the Git tag string (for example, `v0.7.0`).
    pub fn tag(self) -> String {
        format!("v{self}")
    }

    /// Returns the strictly validated GitHub release URL for this version.
    pub fn github_release_url(self) -> String {
        format!("https://github.com/{RELEASE_REPO}/releases/tag/v{self}")
    }
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.rc, other.rc) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            })
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(rc) = self.rc {
            write!(f, "-rc.{rc}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_versions_and_rejects_malformed_tags() {
        assert_eq!(
            ReleaseVersion::parse("v0.6.4"),
            Some(ReleaseVersion {
                major: 0,
                minor: 6,
                patch: 4,
                rc: None,
            })
        );
        assert_eq!(
            ReleaseVersion::parse("0.7.0-rc.2"),
            Some(ReleaseVersion {
                major: 0,
                minor: 7,
                patch: 0,
                rc: Some(2),
            })
        );
        for bad in [
            "",
            "vv0.6.4",
            "0.6",
            "0.6.4.1",
            "01.2.3",
            "0.6.4-beta.1",
            "0.6.4-rc.01",
            "v0.7.0/../../evil",
            "v0.7.0?x=1",
            "https://evil.example/v0.7.0",
            "v0.7.0\x1b[31m",
        ] {
            assert_eq!(ReleaseVersion::parse(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn orders_semver_and_filters_prereleases_for_stable_installs() {
        let v064 = ReleaseVersion::parse("0.6.4").unwrap_or(ReleaseVersion {
            major: 0,
            minor: 0,
            patch: 0,
            rc: None,
        });
        let v070_rc1 = ReleaseVersion::parse("0.7.0-rc.1").unwrap_or(v064);
        let v070_rc2 = ReleaseVersion::parse("0.7.0-rc.2").unwrap_or(v064);
        let v070 = ReleaseVersion::parse("0.7.0").unwrap_or(v064);

        assert!(v070 > v070_rc2);
        assert!(v070_rc2 > v070_rc1);
        assert!(v070_rc1 > v064);

        assert!(v070.is_newer_than(v064));
        assert!(!v064.is_newer_than(v064));
        assert!(!v064.is_newer_than(v070));
        assert!(!v070_rc1.is_newer_than(v064));
        assert!(v070_rc2.is_newer_than(v070_rc1));
        assert!(v070.is_newer_than(v070_rc2));
    }

    #[test]
    fn builds_strictly_validated_github_release_url() {
        let v = ReleaseVersion::parse("v0.7.0").unwrap_or(ReleaseVersion {
            major: 0,
            minor: 0,
            patch: 0,
            rc: None,
        });
        assert_eq!(
            v.github_release_url(),
            "https://github.com/zunh-dev/riposte/releases/tag/v0.7.0"
        );
        assert_eq!(v.tag(), "v0.7.0");
    }
}

//! Semantic versions (`X.Y.Z`, numeric, no prerelease in v1) and
//! dependency constraints (`name`, `name (= 1.2.3)`, `name (>= 1.2.3)`,
//! `name (< 1.2.3)`, `name (<= …)`, `name (> …)`).

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse(s: &str) -> Result<Version, String> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() != 3 {
            return Err(format!("version {s:?} must be X.Y.Z"));
        }
        let mut nums = [0u64; 3];
        for (i, p) in parts.iter().enumerate() {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("version {s:?}: component {p:?} is not numeric"));
            }
            // No leading zeroes except the number zero itself.
            if p.len() > 1 && p.starts_with('0') {
                return Err(format!("version {s:?}: leading zeroes are not allowed"));
            }
            nums[i] = p
                .parse::<u64>()
                .map_err(|_| format!("version {s:?}: component {p:?} is too large"))?;
        }
        Ok(Version {
            major: nums[0],
            minor: nums[1],
            patch: nums[2],
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constraint {
    pub name: String,
    pub op: Option<(Op, Version)>,
}

impl Constraint {
    /// Parse one dependency string. The name rules are the same as
    /// package names (see `manifest::valid_name`).
    pub fn parse(s: &str) -> Result<Constraint, String> {
        let s = s.trim();
        if s.is_empty() {
            return Err("empty dependency".to_string());
        }
        if let Some(open) = s.find('(') {
            let name = s[..open].trim();
            if !crate::manifest::valid_name(name) {
                return Err(format!("bad dependency name {name:?}"));
            }
            let rest = s[open + 1..].trim();
            let close = rest
                .find(')')
                .ok_or_else(|| format!("dependency {s:?}: missing ')'"))?;
            if rest[close + 1..].trim() != "" {
                return Err(format!("dependency {s:?}: trailing text after ')'"));
            }
            let inner = rest[..close].trim();
            let (op, ver) = if let Some(v) = inner.strip_prefix(">=") {
                (Op::Ge, v.trim())
            } else if let Some(v) = inner.strip_prefix("<=") {
                (Op::Le, v.trim())
            } else if let Some(v) = inner.strip_prefix('=') {
                (Op::Eq, v.trim())
            } else if let Some(v) = inner.strip_prefix('>') {
                (Op::Gt, v.trim())
            } else if let Some(v) = inner.strip_prefix('<') {
                (Op::Lt, v.trim())
            } else {
                return Err(format!(
                    "dependency {s:?}: constraint must start with =, >=, >, <= or <"
                ));
            };
            Ok(Constraint {
                name: name.to_string(),
                op: Some((op, Version::parse(ver)?)),
            })
        } else {
            if s.contains(char::is_whitespace) {
                return Err(format!("dependency {s:?}: unexpected whitespace"));
            }
            if !crate::manifest::valid_name(s) {
                return Err(format!("bad dependency name {s:?}"));
            }
            Ok(Constraint {
                name: s.to_string(),
                op: None,
            })
        }
    }

    pub fn satisfied_by(&self, version: Version) -> bool {
        match self.op {
            None => true,
            Some((Op::Eq, v)) => version.cmp(&v) == Ordering::Equal,
            Some((Op::Ge, v)) => version.cmp(&v) != Ordering::Less,
            Some((Op::Gt, v)) => version.cmp(&v) == Ordering::Greater,
            Some((Op::Le, v)) => version.cmp(&v) != Ordering::Greater,
            Some((Op::Lt, v)) => version.cmp(&v) == Ordering::Less,
        }
    }
}

impl fmt::Display for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.op {
            None => write!(f, "{}", self.name),
            Some((Op::Eq, v)) => write!(f, "{} (= {v})", self.name),
            Some((Op::Ge, v)) => write!(f, "{} (>= {v})", self.name),
            Some((Op::Gt, v)) => write!(f, "{} (> {v})", self.name),
            Some((Op::Le, v)) => write!(f, "{} (<= {v})", self.name),
            Some((Op::Lt, v)) => write!(f, "{} (< {v})", self.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_order() {
        assert_eq!(
            Version::parse("0.1.0").unwrap(),
            Version {
                major: 0,
                minor: 1,
                patch: 0
            }
        );
        assert!(Version::parse("1.10.0").unwrap() > Version::parse("1.9.9").unwrap());
        assert!(Version::parse("2.0.0").unwrap() > Version::parse("1.99.99").unwrap());
        assert!(Version::parse("1.2").is_err());
        assert!(Version::parse("1.2.3.4").is_err());
        assert!(Version::parse("01.2.3").is_err());
        assert!(Version::parse("1.2.x").is_err());
        assert!(Version::parse("1.2.3-alpha").is_err());
        assert!(Version::parse("").is_err());
    }

    #[test]
    fn constraints() {
        let c = Constraint::parse("dracnet (>= 0.1.0)").unwrap();
        assert!(c.satisfied_by(Version::parse("0.1.0").unwrap()));
        assert!(c.satisfied_by(Version::parse("1.0.0").unwrap()));
        assert!(!c.satisfied_by(Version::parse("0.0.9").unwrap()));
        let c2 = Constraint::parse("foo (= 1.2.3)").unwrap();
        assert!(c2.satisfied_by(Version::parse("1.2.3").unwrap()));
        assert!(!c2.satisfied_by(Version::parse("1.2.4").unwrap()));
        let c3 = Constraint::parse("bar").unwrap();
        assert!(c3.satisfied_by(Version::parse("0.0.1").unwrap()));
        assert!(Constraint::parse("bad name").is_err());
        assert!(Constraint::parse("foo (>> 1.0.0)").is_err());
        assert!(Constraint::parse("foo (>= 1.0)").is_err());
        assert!(Constraint::parse("foo (>= 1.0.0) extra").is_err());
        assert_eq!(c.to_string(), "dracnet (>= 0.1.0)");
    }
}

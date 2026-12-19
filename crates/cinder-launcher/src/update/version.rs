//! release numbers as the installer api has them: MAJOR.MINOR.PATCH, a leading v is fine.
//! no labels, no build tags, no leading zeros

use std::fmt;

/// compares number by number, so 1.10.0 > 1.9.0
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let mut parts = s.split('.');
        let mut n = [0u64; 3];
        for slot in &mut n {
            let p = parts.next()?;
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            if !digits || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            *slot = p.parse().ok()?;
        }
        parts.next().is_none().then_some(Version(n[0], n[1], n[2]))
    }

    /// everything before 1.0.0
    pub fn beta(&self) -> bool {
        self.0 == 0
    }

    /// "0.2.0 (beta)" or "1.4.2"
    pub fn label(&self) -> String {
        if self.beta() {
            format!("{self} (beta)")
        } else {
            self.to_string()
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_the_api() {
        assert_eq!(Version::parse("1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("v1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("0.10.0"), Some(Version(0, 10, 0)));
        for bad in [
            "1.2",
            "1.2.3.4",
            "1.2.3-beta",
            "1.2.3+abc",
            "01.2.3",
            "1..3",
            "",
            "v",
            "a.b.c",
            "1.2.-3",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn compares_number_by_number() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("1.10.0") > v("1.9.0"));
        assert!(v("1.10.0") > v("1.2.0"));
        assert!(v("2.0.0") > v("1.99.99"));
        assert!(v("1.0.1") > v("1.0.0"));
        assert_eq!(v("v1.0.0"), v("1.0.0"));
    }

    #[test]
    fn betas_are_labelled() {
        assert_eq!(Version(0, 2, 1).label(), "0.2.1 (beta)");
        assert_eq!(Version(1, 0, 0).label(), "1.0.0");
    }
}

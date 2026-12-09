//! Client authentication policy.
//!
//! Real authentication (signed session tokens) arrives in M8. Until then the
//! only way to admit a client is a shared **test token**, which exists only
//! when the crate is built with the `dev-insecure` feature. That feature is a
//! compile error in release builds (see `lib.rs`), so a release server
//! rejects every `Hello` (fail closed). Tracked in TODO.md › Dev zkratky.

use std::fmt;

/// Minimum test token length, so a trivial token cannot be configured.
pub const MIN_DEV_TOKEN_LEN: usize = 16;

#[derive(Clone, PartialEq, Eq, Default)]
pub enum AuthPolicy {
    /// Reject every client. The only policy available without `dev-insecure`.
    #[default]
    DenyAll,
    /// Accept clients presenting exactly this token. Dev builds only.
    #[cfg(feature = "dev-insecure")]
    DevToken(String),
}

impl AuthPolicy {
    /// Dev test-token policy; `None` if the token is too short, too long or
    /// not printable ASCII.
    #[cfg(feature = "dev-insecure")]
    pub fn dev_token(token: &str) -> Option<Self> {
        let ok = (MIN_DEV_TOKEN_LEN..=sixm_proto::Hello::MAX_TOKEN_LEN).contains(&token.len())
            && token.bytes().all(|b| b.is_ascii_graphic());
        ok.then(|| Self::DevToken(token.to_owned()))
    }

    /// Checks a presented token. Never logs it.
    pub fn check(&self, presented: &str) -> bool {
        match self {
            Self::DenyAll => {
                let _ = presented;
                false
            }
            #[cfg(feature = "dev-insecure")]
            Self::DevToken(expected) => constant_time_eq(expected.as_bytes(), presented.as_bytes()),
        }
    }
}

/// Redacted: never prints a token.
impl fmt::Debug for AuthPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DenyAll => write!(f, "DenyAll"),
            #[cfg(feature = "dev-insecure")]
            Self::DevToken(_) => write!(f, "DevToken(<redacted>)"),
        }
    }
}

/// Comparison whose time does not depend on where the inputs differ
/// (length is not secret). Not cryptography, just no early exit.
#[cfg(feature = "dev-insecure")]
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_all_rejects_everything() {
        let p = AuthPolicy::default();
        assert!(!p.check(""));
        assert!(!p.check("anything-at-all-long-enough"));
    }

    #[cfg(feature = "dev-insecure")]
    #[test]
    fn dev_token_matches_exactly() {
        let p = AuthPolicy::dev_token("0123456789abcdef").unwrap();
        assert!(p.check("0123456789abcdef"));
        assert!(!p.check("0123456789abcdeF"));
        assert!(!p.check("0123456789abcde"));
        assert!(!p.check(""));
        assert_eq!(format!("{p:?}"), "DevToken(<redacted>)");
    }

    #[cfg(feature = "dev-insecure")]
    #[test]
    fn dev_token_rejects_weak_tokens() {
        assert!(AuthPolicy::dev_token("short").is_none());
        assert!(AuthPolicy::dev_token("has space in it!!").is_none());
        assert!(AuthPolicy::dev_token(&"x".repeat(65)).is_none());
    }
}

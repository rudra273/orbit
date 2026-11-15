//! Opaque credentials and PKCE.
//!
//! Every credential is 32 random bytes, hex-encoded behind a prefix naming its kind. Only its
//! SHA-256 is stored, so a copy of the database grants nothing. Tokens are opaque rather than
//! signed (JWTs): every request looks its token up, which is what makes revocation immediate.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// What a credential is for, and the prefix its value starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An authorization code: single use, about a minute.
    Code,
    /// An access token for the MCP resource.
    Access,
    /// A refresh token; rotated on every use.
    Refresh,
    /// A long-lived access token for a client that cannot do OAuth, issued by the owner.
    Static,
    /// The owner's session in Orbit's own UI, and the CSRF token that goes with it.
    Session,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Code => "code",
            Kind::Access => "access",
            Kind::Refresh => "refresh",
            Kind::Static => "static",
            Kind::Session => "session",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Kind::Code => "orb_ac_",
            Kind::Access => "orb_at_",
            Kind::Refresh => "orb_rt_",
            Kind::Static => "orb_st_",
            Kind::Session => "orb_ui_",
        }
    }
}

/// A new credential's value.
pub fn generate(kind: Kind) -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system's random source failed");
    format!("{}{}", kind.prefix(), hex(&bytes))
}

/// What is stored for a credential.
pub fn hash(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}

/// PKCE with S256 (RFC 7636 §4.6): the challenge is BASE64URL(SHA256(verifier)).
pub fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    // RFC 7636 §4.1: 43–128 characters from the unreserved set.
    let valid = (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'));
    valid
        && constant_time_eq(
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())).as_bytes(),
            challenge.as_bytes(),
        )
}

/// Whether a code challenge is a well-formed S256 challenge: 43 base64url characters.
pub fn valid_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Compares secrets without leaking where they differ.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_distinct_and_prefixed() {
        let (a, b) = (generate(Kind::Access), generate(Kind::Access));
        assert_ne!(a, b);
        assert!(a.starts_with("orb_at_") && a.len() == 7 + 64);
        assert_eq!(hash(&a).len(), 32);
    }

    #[test]
    fn pkce_follows_rfc_7636() {
        // The example in RFC 7636 Appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert!(valid_challenge(challenge));
        assert!(pkce_matches(verifier, challenge));
        assert!(!pkce_matches("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXK", challenge));
        assert!(!pkce_matches("short", challenge));
    }

    #[test]
    fn compares_whole_secrets() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secret-longer"));
    }
}

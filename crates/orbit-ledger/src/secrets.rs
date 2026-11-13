//! Credentials are not memories: they are removed before anything is stored.
//!
//! The detector knows well-known key prefixes, private-key blocks, JSON Web Tokens, bearer
//! tokens, and values assigned to names such as `password`, `secret`, `api_key` or `token`.
//! It errs toward redacting too much. Checked end to end by the secret-canary suite
//! (`evals/invariants/tests/security.rs`).

use regex::Regex;
use std::sync::LazyLock;

pub const PLACEHOLDER: &str = "⟦secret:redacted⟧";

const KEY_PREFIXES: &[&str] = &[
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "rk_test_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "AKIA",
    "ASIA",
    "AIza",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "npm_",
    "pypi-",
    "hf_",
];

/// Structured secrets: tokens with dots in them, and values assigned to secret-looking names.
static PATTERNS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        // A JSON Web Token: three base64url parts.
        Regex::new(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}").expect("valid"),
        // An HTTP bearer token.
        Regex::new(r"(?i)(bearer\s+)([A-Za-z0-9._~+/-]{20,}=*)").expect("valid"),
        // name = value, for secret-looking names.
        Regex::new(
            r#"(?i)\b([a-z0-9_.-]*(?:password|passwd|secret|api[_-]?key|apikey|access[_-]?key|private[_-]?key|token))(\s*[:=]\s*["']?)([^\s"'`,;]{8,})"#,
        )
        .expect("valid"),
    ]
});
const MIN_SECRET_TAIL: usize = 16;

/// Returns the text with credentials replaced, and how many were found.
pub fn redact_secrets(text: &str) -> (String, usize) {
    let (text, mut found) = redact_private_keys(text);
    let (text, structured) = redact_patterns(&text);
    found += structured;

    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            token.push(c);
        } else {
            found += flush(&mut token, &mut out);
            out.push(c);
        }
    }
    found += flush(&mut token, &mut out);
    (out, found)
}

fn flush(token: &mut String, out: &mut String) -> usize {
    let secret = KEY_PREFIXES
        .iter()
        .any(|p| token.starts_with(p) && token.len() >= p.len() + MIN_SECRET_TAIL);
    out.push_str(if secret { PLACEHOLDER } else { token });
    token.clear();
    secret as usize
}

fn redact_patterns(text: &str) -> (String, usize) {
    let [jwt, bearer, assignment] = &*PATTERNS;
    let mut found = 0;
    let text = jwt.replace_all(text, |_: &regex::Captures| {
        found += 1;
        PLACEHOLDER.to_string()
    });
    let text = bearer.replace_all(&text, |c: &regex::Captures| {
        found += 1;
        format!("{}{PLACEHOLDER}", &c[1])
    });
    let input = text.as_ref();
    let text = assignment.replace_all(input, |c: &regex::Captures| {
        // The placeholder itself reads like `secret:<value>`; never redact inside one.
        let start = c.get(0).map_or(0, |m| m.start());
        if input[..start].ends_with('⟦') {
            return c[0].to_string();
        }
        found += 1;
        format!("{}{}{PLACEHOLDER}", &c[1], &c[2])
    });
    (text.into_owned(), found)
}

fn redact_private_keys(text: &str) -> (String, usize) {
    const BEGIN: &str = "-----BEGIN ";
    const KEY_END: &str = "PRIVATE KEY-----";

    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut found = 0;
    while let Some(start) = rest.find(BEGIN) {
        let block = &rest[start..];
        if !block.contains(KEY_END) {
            break;
        }
        let end = block
            .find("-----END ")
            .and_then(|e| block[e..].find(KEY_END).map(|k| e + k + KEY_END.len()))
            .unwrap_or(block.len());
        out.push_str(&rest[..start]);
        out.push_str(PLACEHOLDER);
        found += 1;
        rest = &block[end..];
    }
    out.push_str(rest);
    (out, found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_an_api_key_and_keeps_the_rest() {
        let (out, n) = redact_secrets("my key is sk-abcdefghijklmnopqrstuv, keep it safe");
        assert_eq!(n, 1);
        assert_eq!(out, format!("my key is {PLACEHOLDER}, keep it safe"));
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let text = "ask-me-anything about sk- prefixes and `cargo test -p orbit-core`";
        assert_eq!(redact_secrets(text), (text.to_string(), 0));
    }

    #[test]
    fn finds_tokens_assignments_and_jwts() {
        for (text, kept) in [
            (
                concat!("STRIPE=sk_live_", "synthetic_redaction_fixture_stripe"),
                "STRIPE=",
            ),
            ("key AIzaSyA1234567890abcdefghijklmnopqr", "key "),
            (concat!("glpat-", "synthetic_redaction_fixture_gitlab"), ""),
            ("password: hunter2hunter2", "password: "),
            (
                "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                "aws_secret_access_key = ",
            ),
            (
                "Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345",
                "Authorization: Bearer ",
            ),
            (
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
                "",
            ),
        ] {
            let (out, n) = redact_secrets(text);
            assert_eq!(n, 1, "{text}");
            assert_eq!(out, format!("{kept}{PLACEHOLDER}"), "{text}");
        }
        for ordinary in [
            "max_tokens = 1024",
            "the token budget is large",
            "hf_hub is a library",
            "password reset flow",
        ] {
            assert_eq!(redact_secrets(ordinary).1, 0, "{ordinary}");
        }
    }

    #[test]
    fn replaces_a_private_key_block() {
        let text = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\nafter";
        let (out, n) = redact_secrets(text);
        assert_eq!(n, 1);
        assert_eq!(out, format!("before\n{PLACEHOLDER}\nafter"));
    }
}

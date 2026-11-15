//! The owner's sign-in to the UI: the owner key once, then a session cookie.
//!
//! The cookie holds a random token (`orb_ui_…`); only its SHA-256 is kept, in memory, so a
//! restart signs the owner out. It is `HttpOnly`, `SameSite=Strict` and scoped to `/ui`, and
//! `Secure` when Orbit is served over HTTPS. Every form carries the session's CSRF token, which
//! is checked on every post.

use orbit_auth::token::{self, Kind, constant_time_eq};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

pub const COOKIE: &str = "orbit_ui";
/// How long a session lasts from sign-in.
pub const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);

struct Entry {
    expires: Instant,
    csrf: String,
}

/// The live sessions.
#[derive(Default)]
pub struct Sessions {
    live: Mutex<HashMap<Vec<u8>, Entry>>,
}

/// A signed-in owner, as a page sees it.
#[derive(Clone, Debug)]
pub struct Session {
    pub csrf: String,
}

impl Sessions {
    /// Starts a session; returns the cookie value.
    pub fn start(&self) -> String {
        let value = token::generate(Kind::Session);
        let mut live = self.live.lock().expect("sessions lock");
        let now = Instant::now();
        live.retain(|_, e| e.expires > now);
        live.insert(
            token::hash(&value),
            Entry {
                expires: now + LIFETIME,
                csrf: token::generate(Kind::Session),
            },
        );
        value
    }

    /// The session a cookie value names, if it is live.
    pub fn get(&self, value: &str) -> Option<Session> {
        let live = self.live.lock().expect("sessions lock");
        live.get(&token::hash(value))
            .filter(|e| e.expires > Instant::now())
            .map(|e| Session { csrf: e.csrf.clone() })
    }

    pub fn end(&self, value: &str) {
        self.live.lock().expect("sessions lock").remove(&token::hash(value));
    }
}

impl Session {
    pub fn csrf_ok(&self, presented: &str) -> bool {
        constant_time_eq(presented.as_bytes(), self.csrf.as_bytes())
    }
}

/// The `Set-Cookie` value for a new session, or for clearing it (`value` empty).
pub fn set_cookie(value: &str, secure: bool) -> String {
    let age = if value.is_empty() { 0 } else { LIFETIME.as_secs() };
    format!(
        "{COOKIE}={value}; Path=/ui; HttpOnly; SameSite=Strict; Max-Age={age}{}",
        if secure { "; Secure" } else { "" }
    )
}

/// The session cookie's value in a `Cookie` header.
pub fn from_header(header: &str) -> Option<&str> {
    header
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_found_by_its_cookie_and_ends() {
        let sessions = Sessions::default();
        let value = sessions.start();
        let s = sessions.get(&value).expect("live");
        assert!(s.csrf_ok(&s.csrf) && !s.csrf_ok("orb_ui_wrong"));
        assert!(sessions.get("orb_ui_other").is_none());
        sessions.end(&value);
        assert!(sessions.get(&value).is_none());
    }

    #[test]
    fn the_cookie_is_strict_and_read_back() {
        let c = set_cookie("orb_ui_x", true);
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict") && c.contains("Secure"));
        assert!(set_cookie("", false).contains("Max-Age=0"));
        assert_eq!(from_header("a=1; orbit_ui=orb_ui_x; b=2"), Some("orb_ui_x"));
        assert_eq!(from_header("a=1"), None);
    }
}

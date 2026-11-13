//! Client registration.
//!
//! Two ways a client becomes known, in the order the MCP specification (2026-07-28) prefers:
//!
//! - **Client ID Metadata Documents** (draft-ietf-oauth-client-id-metadata-document): the
//!   `client_id` is an HTTPS URL, and the document there describes the client. Orbit fetches
//!   it during authorization, requires its `client_id` to equal the URL exactly, and keeps it
//!   for an hour. The fetch only goes to public addresses (no loopback, private or link-local
//!   ranges), pins the address it checked, follows no redirects, and reads at most 64 KiB.
//! - **Pre-registration** by the owner, for clients without a metadata document and for
//!   clients that cannot do OAuth at all (they get a static token instead).
//!
//! Dynamic Client Registration is deprecated in that revision and is not offered.

use crate::AuthError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

/// How long a fetched metadata document is trusted before it is fetched again.
pub const METADATA_TTL: chrono::Duration = chrono::Duration::hours(1);
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DOCUMENT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    MetadataDocument,
    Registered,
}

impl ClientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ClientKind::MetadataDocument => "metadata_document",
            ClientKind::Registered => "registered",
        }
    }
}

/// A known client.
#[derive(Clone, Debug, Serialize)]
pub struct Client {
    pub client_id: String,
    pub kind: ClientKind,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub fetched_at: Option<DateTime<Utc>>,
}

impl Client {
    /// Whether `uri` is one of the client's redirect URIs. Exact match, except that a loopback
    /// redirect URI matches on any port (RFC 8252 §7.3; native clients pick a free port).
    pub fn accepts_redirect(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|r| redirect_matches(r, uri))
    }

    /// The host the consent page must show (the specification requires it).
    pub fn redirect_host(uri: &str) -> String {
        reqwest::Url::parse(uri)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_else(|| uri.to_string())
    }
}

/// The fields Orbit reads from a Client ID Metadata Document (RFC 7591 §2 names).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientMetadata {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    pub client_uri: Option<String>,
}

impl ClientMetadata {
    /// Checks a document fetched from `url`.
    pub fn validate(&self, url: &str) -> Result<(), AuthError> {
        if self.client_id != url {
            return Err(AuthError::InvalidClient(
                "the metadata document's client_id is not its own URL".into(),
            ));
        }
        if self.client_name.trim().is_empty() {
            return Err(AuthError::InvalidClient(
                "the metadata document has no client_name".into(),
            ));
        }
        // Orbit's clients are public clients: PKCE, no client secret or key.
        if self.token_endpoint_auth_method.as_deref().is_some_and(|m| m != "none") {
            return Err(AuthError::InvalidClient(
                "only public clients are supported (token_endpoint_auth_method none)".into(),
            ));
        }
        validate_redirect_uris(&self.redirect_uris)
    }
}

/// Every redirect URI must be HTTPS or loopback HTTP, with no fragment.
pub fn validate_redirect_uris(uris: &[String]) -> Result<(), AuthError> {
    if uris.is_empty() {
        return Err(AuthError::InvalidClient(
            "a client needs at least one redirect_uri".into(),
        ));
    }
    for uri in uris {
        let u = reqwest::Url::parse(uri)
            .map_err(|_| AuthError::InvalidClient(format!("redirect_uri {uri} is not a URL")))?;
        let ok = match u.scheme() {
            "https" => true,
            "http" => is_loopback_host(u.host_str().unwrap_or_default()),
            _ => false,
        };
        if !ok || u.fragment().is_some() {
            return Err(AuthError::InvalidClient(format!(
                "redirect_uri {uri} must be https, or http on localhost"
            )));
        }
    }
    Ok(())
}

/// Whether a `client_id` names a metadata document: an HTTPS URL with a path.
pub fn is_metadata_url(client_id: &str) -> bool {
    reqwest::Url::parse(client_id)
        .is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some() && u.path() != "/" && u.fragment().is_none())
}

/// Fetches and validates the metadata document at `client_id`.
pub async fn fetch_metadata(client_id: &str) -> Result<ClientMetadata, AuthError> {
    if !is_metadata_url(client_id) {
        return Err(AuthError::InvalidClient(
            "client_id is not an https URL with a path".into(),
        ));
    }
    let url = reqwest::Url::parse(client_id).expect("checked above");
    let host = url.host_str().expect("checked above").to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| AuthError::InvalidClient(format!("cannot resolve {host}")))?
        .collect();
    let Some(addr) = addrs.first().copied() else {
        return Err(AuthError::InvalidClient(format!("cannot resolve {host}")));
    };
    // Every address must be public, so a host that resolves to both cannot be used to reach an
    // internal one; the request is then pinned to the address checked.
    if addrs.iter().any(|a| !is_public(a.ip())) {
        return Err(AuthError::InvalidClient(
            "the client's metadata host is not a public address".into(),
        ));
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(FETCH_TIMEOUT)
        .resolve(&host, addr)
        .build()
        .map_err(|e| AuthError::InvalidClient(format!("cannot fetch client metadata: {e}")))?;
    let mut response = http
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| AuthError::InvalidClient("cannot fetch the client's metadata document".into()))?;
    if !response.status().is_success() {
        return Err(AuthError::InvalidClient(format!(
            "the client's metadata document returned {}",
            response.status()
        )));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| AuthError::InvalidClient("cannot read the client's metadata document".into()))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_DOCUMENT {
            return Err(AuthError::InvalidClient(
                "the client's metadata document is too large".into(),
            ));
        }
    }
    let metadata: ClientMetadata = serde_json::from_slice(&body)
        .map_err(|e| AuthError::InvalidClient(format!("the client's metadata document is not valid: {e}")))?;
    metadata.validate(client_id)?;
    Ok(metadata)
}

fn redirect_matches(registered: &str, presented: &str) -> bool {
    if registered == presented {
        return true;
    }
    let (Ok(r), Ok(p)) = (reqwest::Url::parse(registered), reqwest::Url::parse(presented)) else {
        return false;
    };
    r.scheme() == "http"
        && p.scheme() == "http"
        && is_loopback_host(r.host_str().unwrap_or_default())
        && r.host_str() == p.host_str()
        && r.path() == p.path()
        && r.query() == p.query()
        && p.fragment().is_none()
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Whether an address is on the public internet. Everything else — loopback, private,
/// link-local (including cloud metadata at 169.254.169.254), shared, documentation,
/// multicast, unspecified — is refused for outgoing fetches.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_public_v4(v4),
            None => is_public_v6(v6),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // shared address space, RFC 6598
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 198 && (18..20).contains(&b)) // benchmarking, RFC 2544
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00 // unique local
        || (first & 0xffc0) == 0xfe80 // link-local
        || first == 0x2001 && ip.segments()[1] == 0x0db8) // documentation
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(id: &str) -> ClientMetadata {
        ClientMetadata {
            client_id: id.into(),
            client_name: "Example".into(),
            redirect_uris: vec!["http://127.0.0.1/callback".into()],
            token_endpoint_auth_method: None,
            client_uri: None,
        }
    }

    #[test]
    fn metadata_documents_must_name_themselves() {
        let url = "https://client.example/oauth/metadata.json";
        assert!(metadata(url).validate(url).is_ok());
        assert!(metadata("https://other.example/m.json").validate(url).is_err());
        let mut m = metadata(url);
        m.token_endpoint_auth_method = Some("private_key_jwt".into());
        assert!(m.validate(url).is_err());
        let mut m = metadata(url);
        m.redirect_uris = vec!["http://evil.example/cb".into()];
        assert!(m.validate(url).is_err());
    }

    #[test]
    fn only_https_urls_with_paths_are_metadata_urls() {
        assert!(is_metadata_url("https://client.example/metadata.json"));
        assert!(!is_metadata_url("https://client.example/"));
        assert!(!is_metadata_url("http://client.example/metadata.json"));
        assert!(!is_metadata_url("claude-code"));
    }

    #[test]
    fn loopback_redirects_match_on_any_port() {
        let c = Client {
            client_id: "x".into(),
            kind: ClientKind::Registered,
            client_name: "x".into(),
            redirect_uris: vec!["http://127.0.0.1/callback".into(), "https://app.example/cb".into()],
            fetched_at: None,
        };
        assert!(c.accepts_redirect("http://127.0.0.1:53682/callback"));
        assert!(c.accepts_redirect("https://app.example/cb"));
        assert!(!c.accepts_redirect("https://app.example/cb/extra"));
        assert!(!c.accepts_redirect("https://app.example:8443/cb"));
        assert!(!c.accepts_redirect("http://127.0.0.1:53682/other"));
        assert!(!c.accepts_redirect("http://localhost:53682/callback"));
        assert_eq!(Client::redirect_host("https://app.example/cb"), "app.example");
    }

    #[test]
    fn internal_addresses_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}

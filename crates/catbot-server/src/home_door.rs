//! Home Door loopback security guard (Catbot V1 `REQ-107`, stage 44.1).
//!
//! Catbot V2's Home Door (`127.0.0.1:8798`, or ephemeral fallback port) has no bearer sign-in, so
//! it must answer only Catbot V2's own page and local programs on this computer — never any website
//! or another local web app open in the user's browser.
//!
//! Every request (reads, writes, SSE streams, and unmatched 404 paths) is checked for both:
//! 1. **DNS rebinding (`Host`):** `Host` must be `localhost`, a loopback IP address (`127.0.0.1`
//!    or `[::1]`), or an explicitly configured name in `CATBOT_TRUSTED_HOSTS`.
//! 2. **Cross-origin / cross-port (`Origin`):** When a browser sends `Origin`, its authority
//!    (`host[:port]`) must match the request's exact `Host` (same address and same port). Requests
//!    without `Origin` (CLI, native desktop shell, Studio V2) remain permitted.

use std::net::IpAddr;

use axum::{
    Json,
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Global Axum middleware applied to the entire Home Door router (including 404 fallbacks).
pub async fn guard(req: Request, next: Next) -> Response {
    if let Err(reason) = check_request(&req) {
        eprintln!(
            "catbot-v2 home_door: refused {} {}: {reason}",
            req.method(),
            req.uri().path()
        );
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Catbot V2 answers only its own page on this computer." })),
        )
            .into_response();
    }
    next.run(req).await
}

fn check_request(req: &Request) -> Result<(), String> {
    let header_str = |name: header::HeaderName| -> Option<String> {
        req.headers()
            .get(name)
            .map(|v| v.to_str().unwrap_or("?").to_string())
    };
    let host = header_str(header::HOST).or_else(|| req.uri().authority().map(|a| a.to_string()));
    let origin = header_str(header::ORIGIN);
    let trusted = std::env::var("CATBOT_TRUSTED_HOSTS").unwrap_or_default();
    validate_home_request(host.as_deref(), origin.as_deref(), &trusted)
}

/// Extracts a bare lowercase hostname without port or IPv6 brackets.
fn bare_host(authority: &str) -> String {
    let trimmed = authority.trim().trim_end_matches('/').to_ascii_lowercase();
    if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default().to_string()
    } else {
        trimmed
            .rsplit_once(':')
            .map(|(h, _)| h.to_string())
            .unwrap_or(trimmed)
    }
}

/// Pure validation helper so both unit tests and middleware share identical rules.
pub fn validate_home_request(
    host: Option<&str>,
    origin: Option<&str>,
    trusted_hosts: &str,
) -> Result<(), String> {
    let is_trusted = |name: &str| -> bool {
        trusted_hosts
            .split(',')
            .any(|t| !t.trim().is_empty() && t.trim().eq_ignore_ascii_case(name))
    };

    if let Some(host_val) = host {
        let name = bare_host(host_val);
        let is_loopback_ip = name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if name.is_empty() || (name != "localhost" && !is_loopback_ip && !is_trusted(&name)) {
            return Err(format!("disallowed Host '{host_val}'"));
        }
    }

    let Some(origin_val) = origin else {
        return Ok(());
    };
    let Some((scheme, from_authority)) = origin_val.split_once("://") else {
        return Err(format!("malformed Origin '{origin_val}'"));
    };
    let scheme_ok = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    if !scheme_ok {
        return Err(format!("disallowed Origin scheme '{origin_val}'"));
    }
    let from_clean = from_authority.trim().trim_end_matches('/');
    let same_host_and_port = host.is_some_and(|h| from_clean.eq_ignore_ascii_case(h.trim()));
    if same_host_and_port || is_trusted(&bare_host(from_clean)) {
        Ok(())
    } else {
        Err(format!(
            "Origin '{origin_val}' does not match Host '{}'",
            host.unwrap_or("<none>")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_loopback_host_and_exact_same_port_origin() {
        let ok = |h: &str, o: Option<&str>| validate_home_request(Some(h), o, "").is_ok();

        // Valid: exact same host & port, ephemeral port, IPv6 loopback, and no-Origin CLI/app.
        assert!(ok("127.0.0.1:8798", Some("http://127.0.0.1:8798")));
        assert!(ok("127.0.0.1:54321", Some("http://127.0.0.1:54321")));
        assert!(ok("localhost:8798", Some("http://localhost:8798")));
        assert!(ok("[::1]:8798", Some("http://[::1]:8798")));
        assert!(ok("127.0.0.1:8798", None));
        assert!(validate_home_request(None, None, "").is_ok());

        // Refused: website origins, null origin, other local ports, hostname mismatch, DNS rebinding.
        for bad_origin in [
            "https://evil.example",
            "http://evil.example:8798",
            "null",
            "http://127.0.0.1:3000",
            "http://localhost:8798",
            "file://",
        ] {
            assert!(!ok("127.0.0.1:8798", Some(bad_origin)), "should reject {bad_origin}");
        }
        assert!(!ok("evil.example:8798", None));
        assert!(!ok("evil.example:8798", Some("http://evil.example:8798")));
        assert!(!ok("127.0.0.1.evil.example:8798", None));
        assert!(!ok("192.168.1.50:8798", None));
        assert!(!ok("", None));

        // Explicitly trusted proxy host works when configured.
        assert!(validate_home_request(Some("cat.home"), Some("https://cat.home"), "cat.home").is_ok());
        assert!(validate_home_request(Some("other.home"), None, "cat.home").is_err());
    }
}

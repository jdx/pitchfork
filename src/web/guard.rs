//! Checks which hostnames and origins the web UI and API answer to.
//!
//! - The `Host` must be a name for this machine, or one from
//!   `web.allowed_hosts`.
//! - A request that changes something must come from the web UI's own origin.
//!
//! A request with a valid API token skips both.

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Guard(Arc<Inner>);

struct Inner {
    token: String,
    /// The entries of `web.allowed_hosts`, lowercase, with their port if they
    /// name one.
    allowed: Vec<String>,
    /// Whether `Host` is checked. A listener open to the network is reached by
    /// names pitchfork cannot know, so there it is only checked once
    /// `web.allowed_hosts` says what they are.
    check_host: bool,
    /// Whether the listener itself serves HTTPS, so that its own pages do too.
    https: bool,
}

impl Guard {
    pub(super) fn new(token: &str, loopback: bool, https: bool, allowed_hosts: &str) -> Self {
        let allowed: Vec<String> = allowed_hosts
            .split(',')
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        Self(Arc::new(Inner {
            token: token.to_string(),
            check_host: loopback || !allowed.is_empty(),
            allowed,
            https,
        }))
    }

    /// Why the request is refused, or `None` to let it through.
    fn refusal(&self, request: &Request<Body>) -> Option<String> {
        let headers = request.headers();
        if !self.0.token.is_empty()
            && header_str(headers, "x-pitchfork-token") == Some(&self.0.token)
        {
            return None;
        }

        // HTTP/2 carries the host in the URI instead of a header.
        let host = request
            .uri()
            .authority()
            .map(|a| a.as_str())
            .or_else(|| header_str(headers, header::HOST.as_str()));

        if self.0.check_host
            && let Some(host) = host
            && !self.is_allowed_host(host)
        {
            return Some(format!(
                "Host '{}' is not allowed. To use the web UI under this name, add it to \
                 web.allowed_hosts and restart the supervisor.",
                hostname(host)
            ));
        }

        let safe = matches!(
            *request.method(),
            Method::GET | Method::HEAD | Method::OPTIONS
        );
        if !safe && self.is_cross_origin(headers, host) {
            return Some(
                "Request from another origin refused. If this is the web UI behind a proxy, \
                 add its address as the browser shows it, port included, to \
                 web.allowed_hosts and restart the supervisor."
                    .to_string(),
            );
        }
        None
    }

    fn is_allowed_host(&self, authority: &str) -> bool {
        let host = hostname(authority);
        is_local_name(&host) || self.is_configured_name(&host)
    }

    fn is_configured_name(&self, host: &str) -> bool {
        self.0.allowed.iter().any(|a| hostname(a) == host)
    }

    fn is_cross_origin(&self, headers: &HeaderMap, host: Option<&str>) -> bool {
        // Browsers send this to HTTPS and localhost URLs, and pages cannot set
        // it. It stays right behind a proxy that rewrites `Host`.
        if let Some(site) = header_str(headers, "sec-fetch-site") {
            return !matches!(site, "same-origin" | "none");
        }
        let Some(origin) = headers.get(header::ORIGIN) else {
            // Not a browser: they send an Origin with every such request.
            return false;
        };
        let Some((scheme, authority)) = origin.to_str().ok().and_then(|o| o.split_once("://"))
        else {
            return true;
        };
        // A page can only add X-Forwarded-Host to a request to another origin
        // after a CORS preflight, which this server never grants.
        // Each proxy appends to it, so the browser's destination comes first.
        let forwarded = header_str(headers, "x-forwarded-host")
            .and_then(|hosts| hosts.split(',').next())
            .map(str::trim);
        // Browsers leave the scheme's default port out of an Origin.
        let default_port = if scheme == "https" { ":443" } else { ":80" };
        let is_origin = |h: &str| {
            h.strip_suffix(default_port)
                .unwrap_or(h)
                .eq_ignore_ascii_case(authority)
        };
        // A proxy that names the original host may serve another scheme.
        if forwarded.is_some_and(is_origin) {
            return false;
        }
        // It names the destination, so what the proxy put in `Host` cannot make
        // a page under another name the same origin. The port may be missing.
        if forwarded.is_some_and(|f| hostname(f) != hostname(authority)) {
            return true;
        }
        if self.0.https && scheme != "https" {
            return true;
        }
        if host.is_some_and(is_origin) {
            return false;
        }
        // A proxy that rewrites `Host` and says nothing about the original
        // leaves only the setting to go by. The whole entry has to match, port
        // included: another port on the same name is another origin.
        let listed = self.0.allowed.iter().any(|a| is_origin(a));
        let rewritten = forwarded.is_none()
            && host.is_none_or(|host| {
                let name = hostname(host);
                // nginx's `Host $host` keeps the name and drops the port.
                !self.is_configured_name(&name) || (!has_port(host) && hostname(authority) == name)
            });
        !(rewritten && listed)
    }
}

pub(super) async fn check(guard: Guard, request: Request<Body>, next: Next) -> Response {
    if let Some(reason) = guard.refusal(&request) {
        warn!("Web request to {} refused: {reason}", request.uri());
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    next.run(request).await
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The host of an `authority`, without its port, brackets or trailing dot, in
/// lowercase.
fn hostname(authority: &str) -> String {
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        // More than one colon is a bare IPv6 address, not a port.
        None => match authority.split_once(':') {
            Some((host, port)) if !port.contains(':') => host,
            _ => authority,
        },
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Whether an `authority` names a port.
fn has_port(authority: &str) -> bool {
    match authority.rsplit_once(']') {
        Some((_, rest)) => rest.starts_with(':'),
        // More than one colon is a bare IPv6 address, not a port.
        None => authority.matches(':').count() == 1,
    }
}

/// `localhost`, a name under it, or an IP address.
fn is_local_name(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<Ipv4Addr>().is_ok()
        || host.parse::<Ipv6Addr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: Method, headers: &[(&str, &str)]) -> Request<Body> {
        let mut builder = Request::builder().method(method).uri("/api/daemons");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder.body(Body::empty()).unwrap()
    }

    fn allowed(guard: &Guard, method: Method, headers: &[(&str, &str)]) -> bool {
        guard.refusal(&request(method, headers)).is_none()
    }

    #[test]
    fn local_hosts_are_allowed() {
        let guard = Guard::new("", true, false, "");
        for host in [
            "localhost",
            "localhost:3120",
            "LOCALHOST.:3120",
            "127.0.0.1:3120",
            "[::1]:3120",
            "pitchfork.localhost",
        ] {
            assert!(allowed(&guard, Method::GET, &[("host", host)]), "{host}");
        }
    }

    #[test]
    fn other_hosts_are_refused_on_loopback() {
        let guard = Guard::new("", true, false, "");
        for host in [
            "example.com",
            "example.com:3120",
            "localhost.example.com",
            "127.0.0.1.example.com",
            "notlocalhost",
            "",
        ] {
            assert!(!allowed(&guard, Method::GET, &[("host", host)]), "{host}");
        }
    }

    #[test]
    fn http2_authority_is_checked() {
        let guard = Guard::new("", true, false, "");
        let to = |uri: &str| Request::builder().uri(uri).body(Body::empty()).unwrap();
        assert!(guard.refusal(&to("https://localhost:3120/")).is_none());
        assert!(guard.refusal(&to("https://example.com:3120/")).is_some());
    }

    #[test]
    fn configured_hosts_are_allowed() {
        let guard = Guard::new("", true, false, "Ps.Example.com, other.test");
        assert!(allowed(&guard, Method::GET, &[("host", "ps.example.com")]));
        assert!(allowed(&guard, Method::GET, &[("host", "other.test:80")]));
        assert!(!allowed(&guard, Method::GET, &[("host", "example.com")]));
    }

    #[test]
    fn network_listener_checks_host_only_when_configured() {
        let host = [("host", "devbox.lan:3120")];
        assert!(allowed(
            &Guard::new("t", false, false, ""),
            Method::GET,
            &host
        ));
        assert!(!allowed(
            &Guard::new("t", false, false, "a.lan"),
            Method::GET,
            &host
        ));
    }

    #[test]
    fn valid_token_skips_the_checks() {
        let guard = Guard::new("secret", true, false, "");
        let with = |token| {
            [
                ("host", "pitchfork.example.com"),
                ("origin", "https://elsewhere.example"),
                ("x-pitchfork-token", token),
            ]
        };
        assert!(allowed(&guard, Method::POST, &with("secret")));
        assert!(!allowed(&guard, Method::POST, &with("wrong")));
        // With no token configured, an empty one proves nothing.
        assert!(!allowed(
            &Guard::new("", true, false, ""),
            Method::POST,
            &with("")
        ));
    }

    #[test]
    fn cross_origin_changes_are_refused() {
        let guard = Guard::new("", true, false, "");
        for from in [
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
            ("origin", "https://example.com"),
            ("origin", "http://localhost:8080"),
            ("origin", "null"),
        ] {
            for method in [Method::POST, Method::DELETE] {
                assert!(
                    !allowed(&guard, method, &[("host", "localhost:3120"), from]),
                    "{from:?}"
                );
            }
        }
    }

    #[test]
    fn own_and_non_browser_changes_are_allowed() {
        let guard = Guard::new("", true, false, "");
        let host = ("host", "localhost:3120");
        for headers in [
            // curl
            vec![host],
            vec![host, ("origin", "http://localhost:3120")],
            // The Vite dev server, which rewrites Host but not Origin
            vec![
                host,
                ("origin", "http://localhost:5173"),
                ("sec-fetch-site", "same-origin"),
            ],
            // pitchfork's own proxy, over plain HTTP on a custom TLD
            vec![
                host,
                ("origin", "http://pitchfork.test"),
                ("x-forwarded-host", "pitchfork.test"),
            ],
        ] {
            assert!(allowed(&guard, Method::POST, &headers), "{headers:?}");
        }
    }

    #[test]
    fn configured_origins_match_with_their_port() {
        let guard = Guard::new("", true, false, "Pitchfork.test, other.test:8443");
        let post =
            |host, origin| allowed(&guard, Method::POST, &[("host", host), ("origin", origin)]);
        // Behind a proxy that rewrites Host
        assert!(post("localhost:3120", "http://pitchfork.test"));
        assert!(post("localhost:3120", "http://other.test:8443"));
        assert!(!post("localhost:3120", "http://pitchfork.test:8080"));
        assert!(!post("localhost:3120", "http://other.test"));
        // Behind one that keeps it, the origin has to match it
        assert!(post("pitchfork.test", "http://pitchfork.test"));
        assert!(!post("pitchfork.test", "http://pitchfork.test:8080"));
        assert!(!post("pitchfork.test:9000", "http://pitchfork.test"));
        // Behind one that keeps the name and drops the port
        assert!(post("other.test", "http://other.test:8443"));
        assert!(!post("other.test", "http://other.test:9000"));
        assert!(!post("other.test:3120", "http://other.test:8443"));
        assert!(!post("pitchfork.test", "http://other.test:8443"));
        // The port of an entry does not limit the Host check
        assert!(allowed(&guard, Method::GET, &[("host", "other.test:80")]));
        // A proxy that names the original host is taken at its word
        assert!(!allowed(
            &guard,
            Method::POST,
            &[
                ("host", "localhost:3120"),
                ("x-forwarded-host", "pitchfork.test:9000"),
                ("origin", "http://pitchfork.test"),
            ]
        ));
    }

    #[test]
    fn forwarded_host_decides_over_the_rewritten_host() {
        let guard = Guard::new("", true, false, "ui.test:8080");
        let post = |headers: &[(&str, &str)]| allowed(&guard, Method::POST, headers);
        let rewritten = ("host", "localhost:3120");
        // A page at the address the proxy connects to is not the web UI's.
        assert!(!post(&[
            rewritten,
            ("x-forwarded-host", "ui.test:8080"),
            ("origin", "http://localhost:3120"),
        ]));
        for forwarded in ["ui.test:8080", "ui.test:8080, inner.test"] {
            assert!(post(&[
                rewritten,
                ("x-forwarded-host", forwarded),
                ("origin", "http://ui.test:8080"),
            ]));
        }
        // `Host` is a listed name of the proxy's own.
        let named = Guard::new("", true, false, "ui.test:8080, backend");
        let headers = [
            ("host", "backend:3120"),
            ("x-forwarded-host", "ui.test:8080"),
            ("origin", "http://ui.test:8080"),
        ];
        assert!(allowed(&named, Method::POST, &headers));
        // nginx's `X-Forwarded-Host $host` drops the port, `Host` keeps it.
        let headers = |origin| {
            [
                ("host", "ui.test:8080"),
                ("x-forwarded-host", "ui.test"),
                ("origin", origin),
            ]
        };
        assert!(post(&headers("http://ui.test:8080")));
        assert!(!post(&headers("http://ui.test:9090")));
    }

    #[test]
    fn https_listener_refuses_its_plain_http_origin() {
        let post = |https, headers: &[(&str, &str)]| {
            allowed(
                &Guard::new("", true, https, "a.test"),
                Method::POST,
                headers,
            )
        };
        let host = ("host", "a.test:3120");
        assert!(post(true, &[host, ("origin", "https://a.test:3120")]));
        assert!(!post(true, &[host, ("origin", "http://a.test:3120")]));
        // Nor does the setting let it in
        assert!(!post(
            true,
            &[("host", "a.test"), ("origin", "http://a.test")]
        ));
        assert!(!post(
            true,
            &[("host", "localhost:3120"), ("origin", "http://a.test")]
        ));
        // A proxy that says so may serve plain HTTP in front of it
        assert!(post(
            true,
            &[
                ("host", "localhost:3120"),
                ("x-forwarded-host", "a.test"),
                ("origin", "http://a.test"),
            ]
        ));
        // A proxy in front of a plain HTTP listener may serve HTTPS.
        assert!(post(false, &[host, ("origin", "https://a.test:3120")]));
    }

    #[test]
    fn default_ports_and_ipv6_origins_match() {
        let guard = Guard::new("", true, false, "pitchfork.test, [2001:db8::1]:8443");
        let post =
            |host, origin| allowed(&guard, Method::POST, &[("host", host), ("origin", origin)]);
        assert!(post("pitchfork.test:80", "http://pitchfork.test"));
        assert!(post("pitchfork.test:443", "https://pitchfork.test"));
        assert!(!post("pitchfork.test:443", "http://pitchfork.test"));
        assert!(post("[2001:db8::1]", "http://[2001:db8::1]:8443"));
        assert!(!post("[2001:db8::1]", "http://[2001:db8::1]:9000"));
        assert!(!post("[2001:db8::1]:3120", "http://[2001:db8::1]:8443"));
    }
}

//! Pure fetch request identity, grants and response bounds (R-SEC-14, R-SEC-18, R-RUN-44).

use http::Uri;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::config::FetchAuthBinding;

/// Maximum response header count (R-SEC-18).
pub const MAX_RESPONSE_HEADERS: usize = 64;
/// Maximum combined response header name and value bytes (R-SEC-18).
pub const MAX_RESPONSE_HEADER_BYTES: usize = 16 * 1024;
/// Maximum fetch input URL bytes (R-SEC-14).
pub const MAX_URL_BYTES: usize = 2048;
/// Response header withheld from fetch results (R-SEC-18).
pub const SET_COOKIE: &str = "set-cookie";

/// Parse the URL as native fetch does, before credentials or transport (R-SEC-14).
pub fn request_uri(url: &str) -> Result<Uri, &'static str> {
    if url.len() > MAX_URL_BYTES {
        return Err("a URL can be at most 2048 bytes");
    }
    let uri: Uri = url.parse().map_err(|_| "the URL is invalid")?;
    if uri
        .authority()
        .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return Err("credentials in URLs are not allowed");
    }
    Ok(uri)
}

/// URI host without IPv6 brackets (R-SEC-14).
pub fn request_host(uri: &Uri) -> Option<&str> {
    uri.host()
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
}

/// The exact URL operand used by verification and browser fixtures (R-SYNTH-72, R-RUN-44).
pub fn fixture_request_identity(url: &str) -> &[u8] {
    url.as_bytes()
}

/// Check the wire response encoding names, returning the offending list if unsupported (R-SEC-18).
pub fn content_encoding<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<String, String> {
    let encodings: Vec<_> = values
        .into_iter()
        .flat_map(|value| value.split(',').map(str::trim))
        .map(|name| if name.is_empty() { "\"\"" } else { name })
        .collect();
    let encoding = if encodings.is_empty() {
        "identity".to_owned()
    } else {
        encodings.join(", ").to_ascii_lowercase()
    };
    match encoding.as_str() {
        "identity" | "gzip" | "x-gzip" | "deflate" => Ok(encoding),
        _ => Err(encoding),
    }
}

/// Whether a fetch host grant matches the URI authority (R-SEC-14).
fn matches_grant(grant: &str, host_lower: &str, port: Option<u16>) -> bool {
    if let Some(suffix) = grant.strip_prefix("*.") {
        host_lower
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1)
    } else {
        grant == host_lower || port.is_some_and(|port| grant == format!("{host_lower}:{port}"))
    }
}

/// A wildcard must exclude every blocked metadata name at admission, before a URL is selected.
pub fn selects_metadata_host(grant: &str) -> bool {
    crate::send::METADATA_HOSTS
        .iter()
        .any(|name| matches_grant(grant, name, None))
}

/// Whether a host spelling can carry a native fetch credential (R-SEC-20).
pub fn eligible_authority(host: &str) -> bool {
    host.is_ascii() && !host.contains('%') && !host.ends_with('.')
}

/// Whether native fetch would bind a credential from this grant to the initial URI (R-SEC-20).
pub fn credential_grant_matches(grant: &str, uri: &Uri) -> bool {
    let Some(host) = uri.host() else { return false };
    let Some(authority) = uri.authority() else { return false };
    let Some((bound_host, bound_port, http_fixture)) = FetchAuthBinding::origin(grant) else {
        return false;
    };
    eligible_authority(host)
        && (authority.as_str() == host || uri.port_u16().is_some())
        && bound_host.eq_ignore_ascii_case(host)
        && effective_port(uri) == bound_port
        && (!grant.contains(':') || uri.port_u16() == Some(bound_port))
        && (uri.scheme_str() == Some("https") || (uri.scheme_str() == Some("http") && http_fixture))
}

/// Whether a normalized fetch response header has a valid name and value (R-SEC-18).
pub fn valid_response_header(name: &str, value: &str) -> bool {
    http::HeaderName::from_bytes(name.as_bytes()).is_ok()
        && velme_builtins::send::response_header_value_valid(value.as_bytes())
}

/// Effective port used for the native request origin (R-SEC-14).
pub fn effective_port(uri: &Uri) -> u16 {
    uri.port_u16().unwrap_or_else(|| default_port(uri))
}

/// Default port for the request scheme (R-SEC-14).
pub fn default_port(uri: &Uri) -> u16 {
    if uri.scheme_str() == Some("https") { 443 } else { 80 }
}

/// Native fetch address floor (R-SEC-14).
pub fn floor_address(address: IpAddr) -> bool {
    fn v4(address: Ipv4Addr) -> bool {
        address.is_link_local() || address == Ipv4Addr::new(100, 100, 100, 200)
    }
    match address {
        IpAddr::V4(address) => v4(address),
        IpAddr::V6(address) => {
            let parts = address.segments();
            let nat64 = parts[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
            address.is_unicast_link_local()
                || address == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
                || address.to_ipv4().is_some_and(v4)
                || (nat64
                    && v4(Ipv4Addr::new(
                        (parts[6] >> 8) as u8,
                        parts[6] as u8,
                        (parts[7] >> 8) as u8,
                        parts[7] as u8,
                    )))
        }
    }
}

/// Fetch diagnostic target with credentials, query and fragment removed (R-RUN-37).
pub fn safe_fetch_target(value: &str) -> String {
    let Ok(mut url) = url::Url::parse(value) else {
        return "<invalid URL>".to_owned();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

/// Whether the authority is selectable under any fetch grant, before scheme and host policy.
pub fn granted_authority(grants: &[String], uri: &Uri, host: &str) -> bool {
    matching_authorities(grants, uri, host).next().is_some()
}

/// All configured entries admitting this authority, including overlapping grants (D-349).
pub fn matching_authorities<'a>(
    grants: &'a [String],
    uri: &Uri,
    host: &str,
) -> impl Iterator<Item = &'a String> + use<'a> {
    let host_lower = host.to_ascii_lowercase();
    let port = uri.port_u16();
    grants
        .iter()
        .filter(move |grant| matches_grant(grant, &host_lower, port))
}

/// Why the fetch grant refuses `uri` (R-SEC-14), or `None` when it admits it.
pub fn grant_refusal(grants: &[String], uri: &Uri, scheme: &str, host: &str) -> Option<&'static str> {
    if !granted_authority(grants, uri, host) {
        return Some("the host is outside the fetch grant");
    }
    if scheme == "http" {
        let host_lower = host.to_ascii_lowercase();
        let loopback =
            host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        let named_port = uri
            .port_u16()
            .is_some_and(|port| grants.contains(&format!("{host_lower}:{port}")));
        if !loopback || !named_port {
            return Some("plain http needs a granted loopback port");
        }
    } else if scheme != "https" {
        return Some("only https and granted loopback http are allowed");
    }
    None
}

/// Whether a literal or resolved address is public unicast (R-SEC-21).
pub fn public_unicast(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => public_ipv6(ip),
    }
}

fn public_ipv6(ip: Ipv6Addr) -> bool {
    // Global unicast allocations, excluding IETF protocol assignments, documentation and transition mechanisms.
    let [a, b, _, _, e, f, _, _] = ip.segments();
    matches!(a, 0x2000..=0x3fff)
        && !matches!(
            (a, b),
            (0x2001, 0..=0x01ff | 0x0db8) | (0x2002, _) | (0x3ffe, _) | (0x3fff, 0..=0x0fff)
        )
        && !matches!((e, f), (0 | 0x0200, 0x5efe))
}

/// Whether a browser fixture request names a public host without consulting DNS (R-RUN-44).
pub fn public_fetch_host(uri: &Uri) -> bool {
    let Some(host) = uri.host() else {
        return false;
    };
    match url::Host::parse(host) {
        Ok(url::Host::Ipv4(ip)) => public_unicast(ip.into()) && !floor_address(ip.into()),
        Ok(url::Host::Ipv6(ip)) => public_unicast(ip.into()) && !floor_address(ip.into()),
        Ok(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            !crate::send::metadata_host(name) && name != "localhost" && !name.ends_with(".localhost")
        }
        Err(_) => false,
    }
}

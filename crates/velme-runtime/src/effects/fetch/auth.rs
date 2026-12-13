use ureq::http::header::{AUTHORIZATION, HOST, HeaderName, HeaderValue, USER_AGENT};
use ureq::http::uri::PathAndQuery;
use ureq::http::{Uri, Version};
use velme_builtins::execution::{Error, Failure};

use super::{FetchCredentials, safe_fetch_target};
use crate::{FetchAuthBinding, FetchAuthPlacement};

const MAX_WIRE_URL: usize = 16 * 1024;
const MAX_REQUEST_HEADERS: usize = 8 * 1024;
pub(super) const USER_AGENT_VALUE: &str = concat!("velme/", env!("CARGO_PKG_VERSION"));

pub(super) struct Credential<'a> {
    explicit_port: bool,
    placement: &'a FetchAuthPlacement,
    pub(super) value: &'a std::sync::Arc<str>,
}

impl<'a> Credential<'a> {
    pub(super) fn for_initial_url(snapshot: &'a FetchCredentials, uri: &Uri) -> Option<Self> {
        let host = uri.host()?;
        let authority = uri.authority()?.as_str();
        if !eligible_authority(host) || (authority != host && uri.port_u16().is_none()) {
            return None;
        }
        let scheme = uri.scheme_str()?;
        let port = effective_port(uri);
        snapshot.bindings.iter().find_map(|(grant, binding)| {
            let (bound_host, bound_port, http_fixture) = FetchAuthBinding::origin(grant)?;
            let explicit_port = grant.contains(':');
            if !bound_host.eq_ignore_ascii_case(host)
                || port != bound_port
                || (explicit_port && uri.port_u16() != Some(port))
                || !(scheme == "https" || (scheme == "http" && http_fixture))
            {
                return None;
            }
            Some(Self {
                explicit_port,
                placement: binding.placement(),
                value: snapshot.values.get(binding.secret())?,
            })
        })
    }

    pub(super) fn accepts_port(&self, uri: &Uri) -> bool {
        !self.explicit_port || uri.port_u16().is_some()
    }
}

fn eligible_authority(host: &str) -> bool {
    host.is_ascii() && !host.contains('%') && !host.ends_with('.')
}

pub(super) fn effective_port(uri: &Uri) -> u16 {
    uri.port_u16().unwrap_or_else(|| default_port(uri))
}

fn default_port(uri: &Uri) -> u16 {
    if uri.scheme_str() == Some("https") { 443 } else { 80 }
}

pub(super) fn same_origin(current: &Uri, next: &Uri) -> bool {
    current.scheme() == next.scheme()
        && current
            .host()
            .zip(next.host())
            .is_some_and(|(current, next)| current.eq_ignore_ascii_case(next))
        && effective_port(current) == effective_port(next)
}

/// Keep the explicit port that URL joining elides for a scheme's default. A rewritten authority cannot carry a
/// credential: compare to the spelling from Location, or inherit the previous authority for a relative reference.
pub(super) fn resolve_redirect(
    base: &url::Url,
    current: &Uri,
    location: &str,
) -> Result<(String, bool), url::ParseError> {
    use url::Position;

    let resolved = base.join(location)?;
    let location = location.trim_matches(|ch| ch <= ' ');
    // URL joining strips tabs and line breaks before distinguishing relative paths from new authorities.
    let authority_reference = location.replace(['\t', '\r', '\n'], "");
    let raw_authority = redirect_authority(base.scheme(), &authority_reference);
    let original_authority = match raw_authority {
        Some(authority) => authority.parse::<ureq::http::uri::Authority>().ok(),
        None => current.authority().cloned(),
    };
    let raw_host_matches = original_authority.as_ref().is_some_and(|authority| {
        eligible_authority(authority.host())
            && resolved
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case(authority.host()))
    });
    let explicit = raw_authority
        .and_then(|authority| authority.rsplit_once(':'))
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .or_else(|| {
            if raw_authority.is_none() {
                current.port_u16()
            } else {
                None
            }
        });
    let mut target = resolved[..Position::AfterPort].to_owned();
    if let Some(port) = explicit
        && resolved.port().is_none()
        && Some(port) == resolved.port_or_known_default()
    {
        target.push(':');
        target.push_str(&port.to_string());
    }
    target.push_str(resolved.path());
    let reference = location.split('#').next().unwrap_or_default();
    let original_query = if reference.is_empty() {
        current.query()
    } else {
        reference.split_once('?').map(|(_, query)| query)
    };
    if let Some(query) = resolved.query() {
        let original_query = original_query.filter(|raw| format!("/?{raw}").parse::<PathAndQuery>().is_ok());
        target.push('?');
        target.push_str(original_query.unwrap_or(query));
    }
    if let Some(fragment) = resolved.fragment() {
        target.push('#');
        target.push_str(fragment);
    }
    Ok((target, raw_host_matches))
}

fn redirect_authority<'a>(base_scheme: &str, reference: &'a str) -> Option<&'a str> {
    let prefix = reference.split(['/', '\\', '?', '#']).next()?;
    let (rest, new_scheme) = match prefix.split_once(':') {
        Some((scheme, _)) => (
            reference.get(scheme.len() + 1..)?,
            !scheme.eq_ignore_ascii_case(base_scheme),
        ),
        None => (reference, false),
    };
    let tail = rest.trim_start_matches(['/', '\\']);
    (new_scheme || rest.len() - tail.len() >= 2).then(|| tail.split(['/', '\\', '?', '#']).next().unwrap_or_default())
}

// The credential-bearing URL and header are host-private.
pub(super) struct WireRequest {
    uri: Uri,
    host: String,
    pub(super) attachment: Option<Attachment>,
}

pub(super) enum Attachment {
    Query(PathAndQuery),
    Header(HeaderName, HeaderValue),
}

impl Attachment {
    pub(super) fn add_to_get(&self, request: &[u8]) -> std::io::Result<Vec<u8>> {
        let invalid = || std::io::Error::other("invalid origin request");
        let line_end = request
            .windows(2)
            .position(|pair| pair == b"\r\n")
            .ok_or_else(invalid)?;
        let line = request.get(..line_end).ok_or_else(invalid)?;
        if !line.starts_with(b"GET /") || !line.ends_with(b" HTTP/1.1") || !request.ends_with(b"\r\n\r\n") {
            return Err(invalid());
        }
        let mut wire = Vec::new();
        match self {
            Self::Query(target) => {
                wire.extend_from_slice(b"GET ");
                wire.extend_from_slice(target.path().as_bytes());
                wire.push(b'?');
                wire.extend_from_slice(target.query().ok_or_else(invalid)?.as_bytes());
                wire.extend_from_slice(b" HTTP/1.1");
                wire.extend_from_slice(request.get(line_end..).ok_or_else(invalid)?);
            }
            Self::Header(name, value) => {
                wire.extend_from_slice(request.strip_suffix(b"\r\n").ok_or_else(invalid)?);
                wire.extend_from_slice(name.as_str().as_bytes());
                wire.extend_from_slice(b": ");
                wire.extend_from_slice(value.as_bytes());
                wire.extend_from_slice(b"\r\n\r\n");
            }
        }
        Ok(wire)
    }
}

impl WireRequest {
    pub(super) fn uri_with_attachment(&self) -> Result<Uri, ureq::http::uri::InvalidUriParts> {
        let Some(Attachment::Query(query)) = &self.attachment else {
            return Ok(self.uri.clone());
        };
        let mut parts = self.uri.clone().into_parts();
        parts.path_and_query = Some(query.clone());
        Uri::from_parts(parts)
    }

    pub(super) fn build(
        url: &str,
        uri: Uri,
        credential: Option<&Credential<'_>>,
        snapshot: Option<&FetchCredentials>,
    ) -> Result<Self, Failure> {
        let refuse = |reason: &str| Error::out_of_scope("fetch", &safe_fetch_target(url), reason, None);
        // Uri omits the fragment and renders an empty path as the slash sent on the wire.
        let mut wire_url = uri.to_string();
        let query = uri.query().unwrap_or_default();
        if let Some(FetchAuthPlacement::Query(param)) = credential.map(|credential| credential.placement)
            && (query.contains(';')
                || query.split('&').any(|field| {
                    let name = field.split_once('=').map_or(field, |(name, _)| name);
                    percent_decode(name.as_bytes(), true).is_none_or(|name| name == param.as_bytes())
                }))
        {
            let param = super::redacted(snapshot, param);
            return Err(refuse(&format!("`{param}` is set by Velme for this host")).into());
        }
        let mut header = None;
        let mut query_attachment = false;
        if let Some(credential) = credential.filter(|credential| credential.accepts_port(&uri)) {
            match credential.placement {
                FetchAuthPlacement::Bearer => {
                    header = Some((AUTHORIZATION, format!("Bearer {}", credential.value)));
                }
                FetchAuthPlacement::Header(name) => {
                    let name =
                        HeaderName::from_bytes(name.as_bytes()).map_err(|_| refuse("invalid credential header"))?;
                    header = Some((name, credential.value.to_string()));
                }
                FetchAuthPlacement::Query(param) => {
                    if uri.query().is_none() {
                        wire_url.push('?');
                    } else if !query.is_empty() {
                        wire_url.push('&');
                    }
                    wire_url.push_str(param);
                    wire_url.push('=');
                    append_encoded(&mut wire_url, credential.value.as_bytes());
                    query_attachment = true;
                }
            }
        }
        if wire_url.len() > MAX_WIRE_URL {
            return Err(refuse("request URL exceeds 16 KiB").into());
        }
        let host = uri.host().ok_or_else(|| refuse("the URL has no host"))?;
        let host = uri
            .port()
            .filter(|port| port.as_u16() != default_port(&uri))
            .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
        // Each header has a colon, a space and CRLF; the block ends with one more CRLF.
        let line_bytes = |name: &HeaderName, value: &str| name.as_str().len() + value.len() + 4;
        let header_bytes = 2
            + line_bytes(&HOST, &host)
            + line_bytes(&USER_AGENT, USER_AGENT_VALUE)
            + header.as_ref().map_or(0, |(name, value)| line_bytes(name, value));
        if header_bytes > MAX_REQUEST_HEADERS {
            return Err(refuse("request headers exceed 8 KiB").into());
        }
        let attachment = if let Some((name, value)) = header {
            let mut value = HeaderValue::from_str(&value).map_err(|_| refuse("invalid credential header"))?;
            value.set_sensitive(true);
            Some(Attachment::Header(name, value))
        } else if query_attachment {
            let wire_uri: Uri = wire_url.parse().map_err(|_| refuse("the URL is invalid"))?;
            let query = wire_uri
                .into_parts()
                .path_and_query
                .ok_or_else(|| refuse("the URL has no path"))?;
            Some(Attachment::Query(query))
        } else {
            None
        };
        Ok(Self { uri, host, attachment })
    }

    pub(super) fn send(self, agent: &ureq::Agent) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        agent
            .get(self.uri)
            .version(Version::HTTP_11)
            .header(HOST, self.host)
            .call()
    }
}

fn append_encoded(out: &mut String, bytes: &[u8]) {
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

fn percent_decode(mut bytes: &[u8], strict: bool) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(bytes.len());

    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        if byte == b'%' {
            if let Some(value) = super::percent_escape(rest) {
                decoded.push(value);
                bytes = rest.get(2..)?;
                continue;
            }
            if strict {
                return None;
            }
        }
        decoded.push(byte);
    }
    Some(decoded)
}
use std::fmt::Write as _;

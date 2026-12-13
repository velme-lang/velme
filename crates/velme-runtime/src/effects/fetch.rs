use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;
use velme_builtins::Value;
use velme_builtins::effect::StopCheck;
use velme_builtins::execution::{Error, Failure};

use super::{FetchCredentials, Grants};
use crate::credentials::{contains_credential, percent_escape, redacted};

use ureq::http::Uri;
use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, DefaultConnector, Transport};

mod auth;

use auth::{Attachment, Credential, USER_AGENT_VALUE, WireRequest, effective_port, resolve_redirect, same_origin};

#[cfg(test)]
mod authenticated_tests;

const MAX_RESPONSE_HEADERS: usize = 64;
const MAX_RESPONSE_HEADER_BYTES: usize = 16 * 1024;

struct CaptureConnector {
    captured: Arc<Mutex<Vec<u8>>>,
    proxy: Option<(ureq::http::Uri, SocketAddr)>,
    attachment: Option<Arc<Attachment>>,
    guard: Option<Arc<ResponseGuard>>,
}

struct CaptureTransport {
    inner: Box<dyn Transport>,
    captured: Arc<Mutex<Vec<u8>>>,
    connect_request: Option<(SocketAddr, Vec<u8>)>,
    head_complete: bool,
    attachment: Option<Arc<Attachment>>,
    guard: Option<Arc<ResponseGuard>>,
}

const REFLECTION: &str = "The server sent this request's credential back. Velme stopped the fetch.";

#[derive(Debug)]
struct ReflectedCredential;

impl std::fmt::Display for ReflectedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(REFLECTION)
    }
}

impl std::error::Error for ReflectedCredential {}

struct ResponseGuard {
    uri: Uri,
    base: Option<url::Url>,
    value: Option<Arc<str>>,
    screening: Option<FetchCredentials>,
}

fn response_guard(
    url: &str,
    uri: &Uri,
    wire: &WireRequest,
    credential: Option<&Arc<str>>,
    screening: Option<&FetchCredentials>,
) -> Result<Option<Arc<ResponseGuard>>, ureq::http::uri::InvalidUriParts> {
    if credential.is_none() && screening.is_none() {
        return Ok(None);
    }
    // A fragment-only Location inherits the query that was sent on the wire.
    let (uri, base) = if screening.is_some() {
        let uri = wire.uri_with_attachment()?;
        let base = url::Url::parse(&uri.to_string()).ok();
        (uri, base)
    } else {
        (uri.clone(), url::Url::parse(url).ok())
    };
    Ok(Some(Arc::new(ResponseGuard {
        uri,
        base,
        value: credential.cloned(),
        screening: screening.cloned(),
    })))
}

impl ResponseGuard {
    fn reflected_in(&self, block: &[u8]) -> bool {
        header_lines(block).any(|line| {
            let Some(colon) = memchr::memchr(b':', line) else {
                return false;
            };
            let (name, value) = line.split_at(colon);
            let check = |bytes: &[u8]| {
                self.screening
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.screens_mixed(bytes))
                    || (!name.eq_ignore_ascii_case(b"set-cookie")
                        && self
                            .value
                            .as_ref()
                            .is_some_and(|value| contains_credential(bytes, value)))
            };
            let value = value.get(1..).unwrap_or_default().trim_ascii();
            check(value)
                || check(name)
                || check(&name.to_ascii_lowercase())
                || (name.eq_ignore_ascii_case(b"location")
                    && self
                        .base
                        .as_ref()
                        .zip(std::str::from_utf8(value).ok())
                        .and_then(|(base, value)| resolve_redirect(base, &self.uri, value).ok())
                        .is_some_and(|(url, _)| check(url.as_bytes())))
        })
    }
}

fn reflection_failure(target: &str, snapshot: Option<&FetchCredentials>) -> RequestError {
    let target = if snapshot.is_some_and(|snapshot| snapshot.screens_mixed(target.as_bytes())) {
        "<redacted URL>"
    } else {
        target
    };
    (Error::effect_failed("fetch", target, REFLECTION, None).into(), false)
}

pub(super) fn is_reflection(failure: &Failure) -> bool {
    matches!(&failure.error, Error::EffectFailed(effect) if effect.reason == REFLECTION)
}

impl CaptureTransport {
    fn transmit(&mut self, wire: &[u8], timeout: NextTimeout) -> Result<(), ureq::Error> {
        for chunk in wire.chunks(self.inner.buffers().output().len()) {
            self.inner
                .buffers()
                .output()
                .get_mut(..chunk.len())
                .ok_or_else(|| std::io::Error::other("invalid transport buffer"))?
                .copy_from_slice(chunk);
            self.inner.transmit_output(chunk.len(), timeout)?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for CaptureConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CaptureConnector")
    }
}

impl std::fmt::Debug for CaptureTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CaptureTransport")
    }
}

impl Connector for CaptureConnector {
    type Out = CaptureTransport;
    fn connect(&self, details: &ConnectionDetails<'_>, chained: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
        let proxy_address = self
            .proxy
            .as_ref()
            .filter(|(uri, _)| details.config.proxy().is_none() && details.uri == uri)
            .map(|(_, addr)| *addr);
        Ok(DefaultConnector::default()
            .connect(details, chained)?
            .map(|inner| CaptureTransport {
                inner,
                captured: self.captured.clone(),
                connect_request: proxy_address.map(|address| (address, Vec::new())),
                head_complete: false,
                guard: proxy_address.is_none().then(|| self.guard.clone()).flatten(),
                attachment: if proxy_address.is_none() {
                    self.attachment.clone()
                } else {
                    None
                },
            }))
    }
}

impl Transport for CaptureTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        // ureq's CONNECT path otherwise asks the proxy to resolve the hostname; its
        // resolve_target mode appends the port twice. Rewrite only CONNECT, keeping
        // the checked address and the proxy's authentication headers intact.
        if let Some((address, mut pending)) = self.connect_request.take() {
            let bytes = self.inner.buffers().output();
            pending.extend_from_slice(
                bytes
                    .get(..amount)
                    .ok_or_else(|| std::io::Error::other("invalid CONNECT buffer"))?,
            );
            if pending.len() > 65536 {
                return Err(std::io::Error::other("CONNECT headers exceed limit").into());
            }
            if !pending.ends_with(b"\r\n\r\n") {
                self.connect_request = Some((address, pending));
                return Ok(());
            }
            let mut lines = pending.split(|b| *b == b'\n');
            let first = lines
                .next()
                .ok_or_else(|| std::io::Error::other("missing CONNECT request"))?;
            if !first.starts_with(b"CONNECT ") {
                return Err(std::io::Error::other("invalid CONNECT request").into());
            }
            let mut rewritten = format!("CONNECT {address} HTTP/1.1\r\nHost: {address}\r\n").into_bytes();
            for line in lines {
                if !line.starts_with(b"Host:") {
                    rewritten.extend_from_slice(line);
                    rewritten.push(b'\n');
                }
            }
            // The final split element is empty: it does not represent another line.
            rewritten.pop();
            return self.transmit(&rewritten, timeout);
        }
        // ureq only handles the pre-attachment GET. Attach after the connector establishes verified TLS (or
        // connects to the checked loopback HTTP fixture), where ureq's request Debug cannot see the credential.
        if let Some(attachment) = self.attachment.take() {
            let output = self.inner.buffers().output();
            let prelude = output
                .get(..amount)
                .ok_or_else(|| std::io::Error::other("invalid request buffer"))?;
            let wire = attachment.add_to_get(prelude)?;
            return self.transmit(&wire, timeout);
        }
        self.inner.transmit_output(amount, timeout)
    }
    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let ready = self.inner.await_input(timeout)?;
        if self.head_complete {
            return Ok(ready);
        }
        let mut input = self.inner.buffers().input();
        while let Some(block) = next_checked_header_block(&mut input)? {
            if self.guard.as_ref().is_some_and(|guard| guard.reflected_in(block)) {
                return Err(std::io::Error::other(ReflectedCredential).into());
            }
            if block.get(9) != Some(&b'1') {
                *self.captured.lock().unwrap_or_else(|e| e.into_inner()) = block.to_vec();
                self.head_complete = true;
                break;
            }
        }
        Ok(ready)
    }
    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

fn header_lines(block: &[u8]) -> impl Iterator<Item = &[u8]> {
    block
        .split(|&byte| byte == b'\n')
        .skip(1)
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .take_while(|line| !line.is_empty())
}

fn next_checked_header_block<'a>(input: &mut &'a [u8]) -> Result<Option<&'a [u8]>, ureq::Error> {
    // The HTTP parser accepts leading blank lines and LF as well as CRLF.
    while let Some(rest) = input.strip_prefix(b"\r\n").or_else(|| input.strip_prefix(b"\n")) {
        *input = rest;
    }
    let Some(status_end) = input.iter().position(|&byte| byte == b'\n') else {
        return Ok(None);
    };
    let mut end = status_end + 1;
    let mut bytes = 0;
    let headers = input.get(end..).unwrap_or_default();
    for (index, line) in headers.split_inclusive(|&byte| byte == b'\n').enumerate() {
        end += line.len();
        if matches!(line, b"\r\n" | b"\n") {
            return Ok(input.split_at_checked(end).map(|(block, rest)| {
                *input = rest;
                block
            }));
        }
        if line == b"\r" {
            break; // The terminating blank line may straddle reads.
        }
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        // The bytes of a partial header are already subject to the limit.
        bytes += match line.iter().position(|&byte| byte == b':') {
            Some(colon) => colon + line.get(colon + 1..).unwrap_or_default().trim_ascii().len(),
            None => line.len(),
        };
        if index >= MAX_RESPONSE_HEADERS || bytes > MAX_RESPONSE_HEADER_BYTES {
            return Err(ureq::Error::LargeResponseHeader(bytes, MAX_RESPONSE_HEADER_BYTES));
        }
    }
    Ok(None)
}

struct Pinned {
    target: Vec<SocketAddr>,
    proxy: Option<ureq::http::Uri>,
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pinned")
    }
}

impl Resolver for Pinned {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if self.proxy.as_ref() == Some(uri) {
            return DefaultResolver::default().resolve(uri, config, timeout);
        }
        let mut result = self.empty();
        for address in &self.target {
            if result.try_push(*address).is_err() {
                break;
            }
        }
        if result.is_empty() {
            Err(ureq::Error::HostNotFound)
        } else {
            Ok(result)
        }
    }
}

/// Resolver used to check and pin every target address before connecting.
pub trait FetchResolver: std::fmt::Debug + Send + Sync {
    /// Resolve a host and port to all candidate addresses.
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>>;
}

#[derive(Debug)]
pub(super) struct SystemResolver;
impl FetchResolver for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        (host, port).to_socket_addrs().map(|addresses| addresses.collect())
    }
}

fn no_proxy_matches(host: &str, value: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    let ip = host.parse::<std::net::IpAddr>().ok();
    value.split(',').map(str::trim).filter(|v| !v.is_empty()).any(|entry| {
        if entry == "*" {
            return true;
        }
        if entry.contains('/') {
            return false;
        }
        let entry = entry.trim_start_matches('.');
        let entry = if let Some(bracketed) = entry.strip_prefix('[') {
            bracketed.split(']').next().unwrap_or("")
        } else if entry.matches(':').count() == 1 {
            entry.split(':').next().unwrap_or("")
        } else {
            entry
        };
        if let Some(ip) = ip {
            return entry.parse::<std::net::IpAddr>().ok() == Some(ip);
        }
        let entry = entry.to_ascii_lowercase();
        host == entry || host.strip_suffix(&entry).is_some_and(|prefix| prefix.ends_with('.'))
    })
}

type RequestError = (Failure, bool);

/// The `VL0608` reason for a response past R-SEC-18's header caps, whichever layer finds it.
const HEADERS_OVER_LIMIT: &str = "response headers exceed the limit";

/// What one fetch reaches the network through: the resolver, the run's proxy settings, and whether any request of the
/// fetch went through a proxy (the event's `proxy`, `runtime/30` R-RUN-37).
pub(super) struct Net<'a> {
    pub(super) resolver: &'a Arc<dyn FetchResolver>,
    pub(super) proxy: &'a super::ProxyEnvironment,
    pub(super) accessed: &'a std::cell::Cell<bool>,
    pub(super) proxied: &'a std::sync::atomic::AtomicBool,
    pub(super) credentials: Option<&'a FetchCredentials>,
}

type Response = (ureq::http::Response<ureq::Body>, Vec<u8>);

fn request(
    grants: &Grants,
    url: &str,
    (uri, credential): (&Uri, Option<&Arc<str>>),
    mut wire: WireRequest,
    wait: &WaitGuard<'_>,
    net: &Net<'_>,
    deadline: Instant,
) -> Result<Response, RequestError> {
    let (resolver, proxy_env) = (net.resolver, net.proxy);
    let target = safe_fetch_target(url);
    let failed = |reason: &str, retryable: bool| {
        (
            Failure::from(Error::effect_failed("fetch", &target, reason, None)),
            retryable,
        )
    };
    let host = uri
        .host()
        .ok_or_else(|| failed("missing host", false))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = effective_port(uri);
    let timeout = deadline.saturating_duration_since(Instant::now()).min(wait.remaining());
    let started = Instant::now();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let resolver = resolver.clone();
    let resolve_host = host.clone();
    std::thread::spawn(move || {
        let _ = tx.send(resolver.resolve(&resolve_host, port));
    });
    let addresses = rx
        .recv_timeout(timeout)
        .map_err(|_| failed("DNS timeout", true))?
        .map_err(|_| failed("DNS failure", true))?;
    if addresses.iter().any(|address| floor_address(address.ip())) {
        return Err((
            Error::out_of_scope("fetch", &target, "DNS answer is refused by the fixed floor", None).into(),
            false,
        ));
    }
    if uri.scheme_str() == Some("http") && addresses.iter().any(|address| !address.ip().is_loopback()) {
        return Err((
            Error::out_of_scope("fetch", &target, "plain HTTP must resolve only to loopback", None).into(),
            false,
        ));
    }
    let timeout = timeout.saturating_sub(started.elapsed()).min(wait.remaining());
    if timeout.is_zero() {
        return Err(failed("timeout", true));
    }
    let proxy = if grants
        .config
        .options
        .get("fetch_proxy")
        .and_then(serde_json::Value::as_str)
        == Some("env")
        && uri.scheme_str() == Some("https")
        && !proxy_env
            .no_proxy
            .as_deref()
            .is_some_and(|value| no_proxy_matches(&host, value))
    {
        proxy_env
            .https_proxy
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(|value| ureq::Proxy::new(value).map_err(|_| failed("invalid proxy URL", false)))
            .transpose()?
    } else {
        None
    };
    if proxy
        .as_ref()
        .is_some_and(|proxy| !matches!(proxy.protocol(), ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https))
    {
        return Err(failed("unsupported proxy protocol", false));
    }
    if proxy.is_some() {
        net.proxied.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let proxy_uri = proxy.as_ref().map(|proxy| proxy.uri().clone());
    let proxy_target = match (&proxy_uri, addresses.first()) {
        (Some(uri), Some(address)) => Some((uri.clone(), *address)),
        (Some(_), None) => return Err(failed("DNS failure", true)),
        _ => None,
    };
    let config = ureq::config::Config::builder()
        .proxy(proxy)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT_VALUE)
        .accept("")
        .accept_encoding("");
    #[cfg(test)]
    let config = if grants.test_fetch_roots.is_empty() {
        config
    } else {
        config.tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::new_with_certs(&grants.test_fetch_roots))
                .build(),
        )
    };
    let config = config.build();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let screening = net.credentials.filter(|snapshot| snapshot.mixed_matcher.is_some());
    let guard = response_guard(url, uri, &wire, credential, screening).map_err(|_| failed("invalid URL", false))?;
    let agent = ureq::Agent::with_parts(
        config,
        CaptureConnector {
            captured: captured.clone(),
            proxy: proxy_target,
            attachment: wire.attachment.take().map(Arc::new),
            guard,
        },
        Pinned {
            target: addresses,
            proxy: proxy_uri,
        },
    );
    net.accessed.set(true);
    let response = wire.send(&agent).map_err(|error| {
        if matches!(&error, ureq::Error::Io(e) if e.get_ref().is_some_and(|cause| cause.is::<ReflectedCredential>())) {
            return reflection_failure(&target, screening);
        }
        // CaptureTransport checks R-SEC-18's caps before ureq processes the header block.
        // ureq also refuses a block past 64 KiB or 128 headers on its own.
        // Its protocol error has no public type, so the count limit is known by its message (pinned by a test).
        let headers_over = matches!(error, ureq::Error::LargeResponseHeader(..))
            || matches!(&error, ureq::Error::Protocol(e) if e.to_string().contains("too many headers"));
        if headers_over {
            return failed(HEADERS_OVER_LIMIT, false);
        }
        let retryable = matches!(error, ureq::Error::Timeout(_) | ureq::Error::HostNotFound)
            || matches!(&error, ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionReset);
        failed("connection failed", retryable)
    })?;
    let headers = std::mem::take(&mut *captured.lock().unwrap_or_else(|e| e.into_inner()));
    Ok((response, headers))
}

fn follow(
    grants: &Grants,
    url: &str,
    wait: &WaitGuard<'_>,
    net: &Net<'_>,
    deadline: Instant,
    stopped: &StopCheck<'_>,
) -> Result<(Response, Option<Arc<str>>), RequestError> {
    let mut current = url.to_owned();
    let redirects = grants
        .config
        .options
        .get("fetch_redirects")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("same-host");
    let max = grants
        .config
        .options
        .get("fetch_max_redirects")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(5);
    let mut hops = 0;
    let mut credential = None;
    let mut on_initial_origin = true;
    loop {
        if stopped() {
            return Err((Error::RunStopped.into(), false));
        }
        check_fetch_target(grants, &current).map_err(|failure| (failure, false))?;
        let invalid = || {
            (
                Error::effect_failed("fetch", &safe_fetch_target(&current), "invalid redirect URL", None).into(),
                false,
            )
        };
        let uri: Uri = current.parse().map_err(|_| invalid())?;
        if hops == 0 {
            credential = net
                .credentials
                .and_then(|snapshot| Credential::for_initial_url(snapshot, &uri));
        }
        let active = credential.as_ref().filter(|_| on_initial_origin);
        let wire =
            WireRequest::build(&current, uri.clone(), active, net.credentials).map_err(|failure| (failure, false))?;
        // Keep guarding even after the first origin change, when later hops are anonymous.
        let value = credential.as_ref().map(|credential| credential.value);
        let (mut response, headers) = request(grants, &current, (&uri, value), wire, wait, net, deadline)?;
        if redirects == "none" || max == 0 || !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(((response, headers), value.cloned()));
        }
        let Some(location) = response.headers().get("location") else {
            return Ok(((response, headers), value.cloned()));
        };
        let base = url::Url::parse(&current).map_err(|_| invalid())?;
        let (destination, raw_host_matches) =
            resolve_redirect(&base, &uri, location.to_str().map_err(|_| invalid())?).map_err(|_| invalid())?;
        let next_uri = destination.parse::<Uri>().ok();
        // A hop the options won't follow is returned as is, with no request to it; one they would follow is
        // checked against the floor at the top of the loop (D-202 (9)).
        let follows = match redirects {
            "same-host" => {
                next_uri
                    .as_ref()
                    .and_then(Uri::host)
                    .zip(base.host_str())
                    .is_some_and(|(next, base)| next.eq_ignore_ascii_case(base))
                    && fetch_grant_admits(grants, &destination)
            }
            "granted-hosts" => fetch_grant_admits(grants, &destination),
            _ => false,
        };
        if !follows {
            return Ok(((response, headers), value.cloned()));
        }
        if value.is_some() || net.credentials.is_some_and(|snapshot| snapshot.mixed_matcher.is_some()) {
            read_body(
                grants,
                &current,
                &mut response,
                net.credentials,
                value.map(AsRef::as_ref),
            )?;
        }
        if hops >= max {
            return Err((
                Error::effect_failed("fetch", &safe_fetch_target(&current), "too many redirects", None).into(),
                false,
            ));
        }
        on_initial_origin &= raw_host_matches && next_uri.as_ref().is_some_and(|next| same_origin(&uri, next));
        current = destination;
        hops += 1;
    }
}

pub(super) fn text(
    grants: &Grants,
    url: &str,
    operation: &str,
    wait: &WaitGuard<'_>,
    net: &Net<'_>,
    retries: &mut u32,
    stopped: &StopCheck<'_>,
) -> Result<Value, Failure> {
    loop {
        if stopped() {
            return Err(Error::RunStopped.into());
        }
        let deadline = Instant::now() + Duration::from_millis(grants.limit("fetch_timeout"));
        let response = follow(grants, url, wait, net, deadline, stopped);
        let (retry_after, attempt) = match response {
            Ok(((mut response, wire), credential)) => {
                let retry_status = matches!(response.status().as_u16(), 429 | 502 | 503 | 504);
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(Duration::from_secs)
                    .map(|delay| delay.min(Duration::from_millis(grants.limit("fetch_timeout"))));
                if retry_status && u64::from(*retries) < grants.limit("fetch_retries") {
                    let checked = if credential.is_some()
                        || net.credentials.is_some_and(|snapshot| snapshot.mixed_matcher.is_some())
                    {
                        read_body(grants, url, &mut response, net.credentials, credential.as_deref())
                    } else {
                        Ok(Vec::new())
                    };
                    let failure = checked.and_then(|_| {
                        Err((
                            Error::effect_failed("fetch", &safe_fetch_target(url), "retryable HTTP status", None)
                                .into(),
                            true,
                        ))
                    });
                    (retry_after, failure)
                } else {
                    let auth_refusal = matches!(response.status().as_u16(), 401 | 403);
                    let decoded = decode_response(
                        grants,
                        url,
                        operation,
                        (response, wire),
                        net.credentials,
                        credential.as_deref(),
                    )
                    .map_err(|(failure, retryable)| (failure, retryable && !auth_refusal));
                    (None, decoded)
                }
            }
            Err(error) => (None, Err(error)),
        };
        match attempt {
            Ok(value) => return Ok(value),
            Err((failure, retryable)) => {
                if !retryable || u64::from(*retries) >= grants.limit("fetch_retries") || wait.expired() {
                    return Err(failure);
                }
                let backoff = retry_after.unwrap_or_else(|| Duration::from_millis(500 * (1u64 << *retries)));
                sleep_until_stopped(wait.wait.clock.as_ref(), backoff.min(wait.remaining()), stopped);
                if stopped() {
                    return Err(Error::RunStopped.into());
                }
                if wait.expired() {
                    return Err(failure);
                }
                *retries += 1;
            }
        }
    }
}

fn decode_response(
    grants: &Grants,
    url: &str,
    operation: &str,
    (mut response, wire_headers): Response,
    snapshot: Option<&FetchCredentials>,
    credential: Option<&str>,
) -> Result<Value, RequestError> {
    let target = safe_fetch_target(url);
    let failed = |reason: &str| (Error::effect_failed("fetch", &target, reason, None).into(), false);
    let status = response.status().as_u16();
    let bytes = if credential.is_some() || snapshot.is_some_and(|snapshot| snapshot.mixed_matcher.is_some()) {
        Some(read_body(grants, url, &mut response, snapshot, credential)?)
    } else {
        None
    };
    if operation == "fetch_text" {
        if status == 404 || status == 410 {
            return Ok(Value::Nothing);
        }
        if !(200..300).contains(&status) {
            return Err(failed(&format!("HTTP status {status}")));
        }
    }
    let bytes = match bytes {
        Some(bytes) => bytes,
        None => read_body(grants, url, &mut response, snapshot, None)?,
    };
    let body = String::from_utf8(bytes).map_err(|_| failed("body is not UTF-8"))?;
    if operation == "fetch_text" {
        return Ok(Value::text(&body));
    }
    let mut values = Vec::new();
    for line in header_lines(&wire_headers) {
        let colon = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or_else(|| failed("invalid response header"))?;
        let name = std::str::from_utf8(line.get(..colon).ok_or_else(|| failed("invalid response header"))?)
            .map_err(|_| failed("invalid response header name"))?;
        if name.eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        let value = line.get(colon + 1..).ok_or_else(|| failed("invalid response header"))?;
        let value = value.trim_ascii();
        let value = match std::str::from_utf8(value) {
            Ok(text) => text.to_owned(),
            Err(_) => value.iter().map(|byte| char::from(*byte)).collect(),
        };
        values.push(Value::record(
            "HttpHeader",
            vec![
                ("name".to_owned(), Value::text(&name.to_ascii_lowercase())),
                ("value".to_owned(), Value::text(&value)),
            ],
        ));
    }
    Ok(Value::record(
        "HttpResponse",
        vec![
            ("status".to_owned(), Value::Number(u64::from(status).into())),
            ("headers".to_owned(), Value::list(values)),
            ("body".to_owned(), Value::text(&body)),
        ],
    ))
}

fn read_body(
    grants: &Grants,
    url: &str,
    response: &mut ureq::http::Response<ureq::Body>,
    snapshot: Option<&FetchCredentials>,
    credential: Option<&str>,
) -> Result<Vec<u8>, RequestError> {
    let target = safe_fetch_target(url);
    let failed = |reason: &str| {
        (
            Failure::from(Error::effect_failed("fetch", &target, reason, None)),
            false,
        )
    };
    let header_values = response
        .headers()
        .get_all("content-encoding")
        .iter()
        .map(|value| {
            value
                .to_str()
                .map(str::to_ascii_lowercase)
                .map_err(|_| failed("invalid Content-Encoding"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let encodings = header_values
        .iter()
        // Each listed coding by name; an empty one is shown as `""` so the message still names it.
        .flat_map(|value| value.split(',').map(str::trim))
        .map(|name| if name.is_empty() { "\"\"" } else { name })
        .collect::<Vec<_>>();
    let encoding = if encodings.is_empty() {
        "identity".to_owned()
    } else {
        encodings.join(", ")
    };
    if !["identity", "gzip", "x-gzip", "deflate"].contains(&encoding.as_str()) {
        return Err(failed(&format!(
            "unsupported Content-Encoding: {}",
            redacted(snapshot, &encoding)
        )));
    }
    let limit = grants.limit("fetch_max_bytes") as usize;
    let mut bytes = Vec::new();
    let raw = response.body_mut().as_reader();
    let mut reader: Box<dyn Read + '_> = match encoding.as_str() {
        "gzip" | "x-gzip" => Box::new(flate2::read::MultiGzDecoder::new(raw)),
        "deflate" => Box::new(flate2::read::ZlibDecoder::new(raw)),
        _ => Box::new(raw),
    };
    let mut buffer = [0u8; 8192];
    let reflected = |bytes: &[u8]| {
        credential.is_some_and(|credential| contains_credential(bytes, credential))
            || snapshot.is_some_and(|snapshot| snapshot.screens_mixed(bytes))
    };
    loop {
        let remaining = limit.saturating_sub(bytes.len());
        let amount = reader
            .read(
                buffer
                    .get_mut(..remaining.clamp(1, 8192))
                    .ok_or_else(|| failed("invalid body buffer size"))?,
            )
            .map_err(|e| {
                if reflected(&bytes) {
                    return reflection_failure(&target, snapshot);
                }
                (
                    failed("response body read failed").0,
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::ConnectionReset
                    ),
                )
            })?;
        if amount == 0 {
            break;
        }
        if amount > remaining {
            if reflected(&bytes) {
                return Err(reflection_failure(&target, snapshot));
            }
            return Err((
                Error::effect_failed(
                    "fetch",
                    &target,
                    "body exceeds fetch_max_bytes",
                    crate::config::effect_limit_help("fetch_max_bytes"),
                )
                .into(),
                false,
            ));
        }
        bytes.extend_from_slice(buffer.get(..amount).ok_or_else(|| failed("invalid body read size"))?);
    }
    if reflected(&bytes) {
        return Err(reflection_failure(&target, snapshot));
    }
    Ok(bytes)
}

fn sleep_until_stopped(clock: &dyn FetchClock, duration: Duration, stopped: &StopCheck<'_>) {
    let mut remaining = duration;
    while !remaining.is_zero() && !stopped() {
        let slice = remaining.min(Duration::from_millis(50));
        clock.sleep(slice);
        remaining -= slice;
    }
}

/// A monotonic clock for fetch time accounting and retry waits.
pub trait FetchClock: std::fmt::Debug + Send + Sync {
    /// Elapsed monotonic time from this clock's arbitrary origin.
    fn now(&self) -> Duration;
    /// Wait for a retry delay.
    fn sleep(&self, duration: Duration);
}

#[derive(Debug)]
struct SystemClock(Instant);
impl FetchClock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[derive(Debug)]
pub(super) struct Wait {
    state: Mutex<WaitState>,
    clock: Arc<dyn FetchClock>,
}
impl Default for Wait {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock(Instant::now())))
    }
}

#[derive(Debug, Default)]
struct WaitState {
    active: usize,
    since: Option<Duration>,
    elapsed: Duration,
}

pub(super) struct WaitGuard<'a> {
    wait: &'a Wait,
    cap: Duration,
}

impl Wait {
    pub(super) fn new(clock: Arc<dyn FetchClock>) -> Self {
        Self {
            state: Mutex::new(WaitState::default()),
            clock,
        }
    }
    pub(super) fn enter(&self, cap_ms: u64) -> WaitGuard<'_> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active == 0 {
            state.since = Some(self.clock.now());
        }
        state.active += 1;
        WaitGuard {
            wait: self,
            cap: Duration::from_millis(cap_ms),
        }
    }
}

impl WaitGuard<'_> {
    fn remaining(&self) -> Duration {
        let state = self.wait.state.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed = state.elapsed
            + state
                .since
                .map_or(Duration::ZERO, |since| self.wait.clock.now().saturating_sub(since));
        self.cap.saturating_sub(elapsed)
    }
    pub(super) fn expired(&self) -> bool {
        self.remaining().is_zero()
    }
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.wait.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        if state.active == 0
            && let Some(since) = state.since.take()
        {
            state.elapsed += self.wait.clock.now().saturating_sub(since);
        }
    }
}

pub(super) fn floor_address(address: IpAddr) -> bool {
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

fn safe_fetch_target(value: &str) -> String {
    let Ok(mut url) = url::Url::parse(value) else {
        return "<invalid URL>".to_owned();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

pub(super) fn check_fetch_target(grants: &Grants, url: &str) -> Result<(), Failure> {
    let target = safe_fetch_target(url);
    let refuse = |reason: &str| {
        Failure::from(velme_builtins::execution::Error::out_of_scope(
            "fetch", &target, reason, None,
        ))
    };
    if url.len() > 2048 {
        return Err(refuse("a URL can be at most 2048 bytes"));
    }
    let uri: ureq::http::Uri = url.parse().map_err(|_| refuse("the URL is invalid"))?;
    if uri
        .authority()
        .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return Err(refuse("credentials in URLs are not allowed"));
    }
    let host = uri.host().ok_or_else(|| refuse("the URL has no host"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if crate::send::metadata_host(host) || host.parse::<IpAddr>().is_ok_and(floor_address) {
        return Err(refuse("the host is refused by the fixed floor"));
    }
    let scheme = uri.scheme_str().ok_or_else(|| refuse("the URL has no scheme"))?;
    match grant_refusal(grants, &uri, scheme, host) {
        Some(reason) => Err(refuse(reason)),
        None => Ok(()),
    }
}

/// Whether the fetch grant admits `url`'s host, port and scheme, leaving the fixed floor aside: a redirect hop the
/// grant doesn't admit isn't followed under `granted-hosts` (D-202 (9)).
fn fetch_grant_admits(grants: &Grants, url: &str) -> bool {
    let Ok(uri) = url.parse::<ureq::http::Uri>() else {
        return false;
    };
    match (uri.scheme_str(), uri.host()) {
        (Some(scheme), Some(host)) => {
            let host = host.trim_start_matches('[').trim_end_matches(']');
            grant_refusal(grants, &uri, scheme, host).is_none()
        }
        _ => false,
    }
}

/// Why the fetch grant refuses `uri` (R-SEC-14), or `None` when it admits it.
fn grant_refusal(grants: &Grants, uri: &ureq::http::Uri, scheme: &str, host: &str) -> Option<&'static str> {
    let host_lower = host.to_ascii_lowercase();
    let matched = grants.config.fetch.iter().any(|grant| {
        if let Some(suffix) = grant.strip_prefix("*.") {
            host_lower
                .strip_suffix(suffix)
                .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1)
        } else {
            grant == &host_lower
                || uri
                    .port_u16()
                    .is_some_and(|port| grant == &format!("{host_lower}:{port}"))
        }
    });
    if !matched {
        return Some("the host is outside the fetch grant");
    }
    if scheme == "http" {
        let loopback =
            host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        let named_port = uri
            .port_u16()
            .is_some_and(|port| grants.config.fetch.contains(&format!("{host_lower}:{port}")));
        if !loopback || !named_port {
            return Some("plain http needs a granted loopback port");
        }
    } else if scheme != "https" {
        return Some("only https and granted loopback http are allowed");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Debug, Default)]
    struct Clock(AtomicU64);
    impl FetchClock for Clock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::SeqCst))
        }
        fn sleep(&self, duration: Duration) {
            self.0.fetch_add(duration.as_millis() as u64, Ordering::SeqCst);
        }
    }

    #[test]
    fn retry_backoff_stops_between_sleep_slices() {
        let clock = Clock::default();
        sleep_until_stopped(&clock, Duration::from_secs(10), &|| {
            clock.now() >= Duration::from_millis(100)
        });
        assert_eq!(clock.now(), Duration::from_millis(100));
    }

    #[test]
    fn t20_wait_overlapping_fetches_charge_the_union_of_intervals() {
        let clock = Arc::new(Clock::default());
        let wait = Wait::new(clock.clone());
        let first = wait.enter(100);
        clock.sleep(Duration::from_millis(10));
        let second = wait.enter(100);
        clock.sleep(Duration::from_millis(10));
        drop(first);
        clock.sleep(Duration::from_millis(10));
        drop(second);
        let next = wait.enter(100);
        assert_eq!(next.remaining(), Duration::from_millis(70));
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::no_proxy_matches;

    #[test]
    fn r_sec_14_no_proxy_curl_rules() {
        for (host, value, expected) in [
            ("sub.Example.test", " OTHER, example.test:123 ", true),
            ("example.test", ".EXAMPLE.TEST", true),
            ("badexample.test", "example.test", false),
            ("anything.test", "*", true),
            ("127.0.0.1", "127.0.0.1:123", true),
            ("127.0.0.2", "127.0.0.1", false),
            ("127.0.0.1", "127.0.0.0/8", false),
            ("::1", "[::1]:123", true),
        ] {
            assert_eq!(no_proxy_matches(host, value), expected, "{host}, {value}");
        }
    }
}

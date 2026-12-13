//! Outbound route grants and host-side preparation (RFC 0007 §2).

pub(crate) use velme_runtime_core::send::FailurePhase;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::net::{IpAddr, Ipv6Addr};

use serde_json::value::RawValue;
use velme_builtins::execution::Error;
use velme_builtins::send::{CAPABILITY, Method, path_args_shape, valid_label};

use crate::FetchAuthPlacement;

const MAX_URL: usize = 2048;
const MAX_SEGMENTS: usize = 16;
const SECRET_PATH: &str = "secret_path";
const METADATA_HOSTS: &[&str] = &["metadata.google.internal", "metadata.goog", "metadata"];

/// Resolved outbound limits in bytes, milliseconds and operation counts (RFC 0007 §6).
pub(crate) const LIMITS: &[(&str, u64, u64, &str)] = &[
    ("send_max_ops", 10, velme_builtins::send::MAX_OPS, "count"),
    ("send_unattended_max_ops", 10, velme_builtins::send::MAX_OPS, "count"),
    ("send_max_bytes", 16 << 10, 64 << 10, "size"),
    ("send_max_response_bytes", 16 << 10, 64 << 10, "size"),
    ("send_timeout", 5_000, 30_000, "time"),
    ("send_max_wait", 30_000, 120_000, "time"),
];

/// Project-declared destinations and their resolved limits. Empty grants have no outbound limits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendConfig {
    /// Destinations in label order.
    pub destinations: BTreeMap<String, Destination>,
    /// Limits with defaults resolved.
    pub limits: BTreeMap<String, u64>,
}

impl SendConfig {
    /// Format the resolved limits and their defaults for approval.
    pub fn displayed_limits(&self) -> impl Iterator<Item = (&'static str, String, String)> + '_ {
        LIMITS.iter().filter_map(|&(key, default, _, kind)| {
            let value = self.limits.get(key)?;
            Some((
                key,
                crate::config::effect_unit(*value, kind),
                crate::config::effect_unit(default, kind),
            ))
        })
    }

    /// Validate the route and encode its public path, if it has one.
    pub fn prepare_route(&self, label: &str, method: Method, path_args: &str) -> Result<Route, Error> {
        let destination = self
            .destinations
            .get(label)
            .ok_or_else(|| Error::out_of_scope(CAPABILITY, "destination", "the label is not granted", None))?;
        let refuse = |reason| Error::out_of_scope(CAPABILITY, label, reason, None);
        if !destination.methods.contains(&method) {
            return Err(refuse("the method is not granted"));
        }
        if metadata_host(destination.host()) {
            return Err(refuse("the host is refused by the fixed floor"));
        }
        destination.prepare_route(path_args).map_err(refuse)
    }
}

/// A validated substitution in a public route.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Substitution {
    kind: Param,
    /// Original typed value before encoding it as a URL segment.
    pub value: serde_json::Value,
}

/// Decode the operands already accepted by the send ABI.
pub fn operands<'a>(
    operation: &str,
    args: &'a [velme_builtins::Value],
) -> Result<(&'a str, Method, &'a str, Option<&'a str>), Error> {
    use velme_builtins::{Value::Text, send};
    let internal = || Error::Builtin(velme_builtins::Error::Internal);
    match (operation, args) {
        (send::REQUEST, [Text(label), Text(method), Text(route), Text(body)]) => {
            let method = Method::parse(method).ok_or_else(internal)?;
            Ok((
                label,
                method,
                route,
                (method != Method::Delete).then_some(body.as_ref()),
            ))
        }
        (send::POST_JSON | send::NOTIFY, [Text(label), Text(route), Text(body)]) => {
            Ok((label, Method::Post, route, Some(body)))
        }
        (send::PUT_JSON, [Text(label), Text(route), Text(body)]) => Ok((label, Method::Put, route, Some(body))),
        (send::PATCH_JSON, [Text(label), Text(route), Text(body)]) => Ok((label, Method::Patch, route, Some(body))),
        (send::DELETE, [Text(label), Text(route)]) => Ok((label, Method::Delete, route, None)),
        _ => Err(internal()),
    }
}

/// Digest the same pre-attachment request in live preparation and offline replay.
pub fn request_event(
    operation: &str,
    operands: (&str, Method, &str, Option<&str>),
    substitutions: &BTreeMap<String, Substitution>,
    encounter_index: usize,
) -> Result<crate::SendEvent, Error> {
    let (label, method, route, body) = operands;
    let canonical = velme_ir::to_canonical_string(&(operation, method, label, substitutions, route, body))
        .map_err(|_| Error::Builtin(velme_builtins::Error::Internal))?;
    Ok(crate::SendEvent {
        mode: if operation == velme_builtins::send::REQUEST {
            "immediate"
        } else {
            "staged"
        },
        method,
        label: label.to_owned(),
        encounter_index,
        request_digest: velme_ir::Fingerprint::of_bytes(canonical.as_bytes()).to_string(),
        request_bytes: canonical.len(),
    })
}

/// A route computed from project and goal inputs, with no private URL in its representation.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// The public path with its arguments encoded.
    Public(String),
    /// The transport must use the URL from its verified snapshot.
    Private,
}

/// Public destination metadata. The private URL, if any, is kept in a host snapshot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Destination {
    origin: String,
    path: String,
    params: BTreeMap<String, Param>,
    #[serde(serialize_with = "serialize_methods")]
    methods: BTreeSet<Method>,
    #[serde(skip_serializing_if = "Option::is_none")]
    binding: Option<Binding>,
}

fn serialize_methods<S: serde::Serializer>(methods: &BTreeSet<Method>, serializer: S) -> Result<S::Ok, S::Error> {
    let mut wire: Vec<_> = methods.iter().map(|method| method.as_str()).collect();
    wire.sort_unstable();
    serde::Serialize::serialize(&wire, serializer)
}

impl Destination {
    pub(crate) fn new(
        origin: String,
        path: String,
        params: BTreeMap<String, Param>,
        methods: BTreeSet<Method>,
        binding: Option<Binding>,
    ) -> Result<Self, &'static str> {
        let private = binding
            .as_ref()
            .is_some_and(|binding| binding.placement == Placement::Url);
        let segments = path.strip_prefix('/').ok_or("an absolute path template")?.split('/');
        let mut placeholders = BTreeSet::new();
        let mut segments = segments.peekable();
        let mut prefix_len = 0;
        let mut private_tail = false;
        while let Some(segment) = segments.next() {
            if let Some(name) = placeholder(segment) {
                if !valid_label(name) || !placeholders.insert(name) || placeholders.len() > MAX_SEGMENTS {
                    return Err("at most 16 unique whole-segment placeholders with lowercase labels");
                }
                if private {
                    if name != SECRET_PATH || segments.peek().is_some() || prefix_len == 0 {
                        return Err("a fixed non-root prefix ending in /{secret_path}");
                    }
                    private_tail = true;
                } else if name == SECRET_PATH {
                    return Err("a public template without the reserved {secret_path}");
                }
            } else if literal(segment) {
                prefix_len += 1;
            } else {
                return Err("nonempty unreserved ASCII path segments other than . and ..");
            }
        }
        if private && !private_tail {
            return Err("a fixed non-root prefix ending in /{secret_path}");
        }
        if (private && !params.is_empty())
            || (!private && !placeholders.into_iter().eq(params.keys().map(String::as_str)))
        {
            return Err("parameter types for exactly the goal-supplied placeholders");
        }
        Ok(Self {
            origin,
            path,
            params,
            methods,
            binding,
        })
    }

    /// The approved HTTPS origin, with implicit port 443.
    pub fn origin(&self) -> &str {
        &self.origin
    }
    /// The approved path template.
    pub fn path(&self) -> &str {
        &self.path
    }
    /// Goal-supplied parameter types.
    pub fn params(&self) -> &BTreeMap<String, Param> {
        &self.params
    }
    /// The approved set of HTTP methods.
    pub fn methods(&self) -> &BTreeSet<Method> {
        &self.methods
    }
    /// Credential binding metadata.
    pub fn binding(&self) -> Option<&Binding> {
        self.binding.as_ref()
    }
    /// The approved DNS name. Dispatch must resolve it as absolute.
    pub fn host(&self) -> &str {
        self.origin.strip_prefix("https://").unwrap_or_default()
    }

    /// Validate and canonicalize a private URL. Errors must name only the public template and binding.
    pub fn canonical_private_url(&self, value: &str) -> Option<String> {
        if self.binding.as_ref()?.placement != Placement::Url || value.len() > MAX_URL + ":443".len() {
            return None;
        }
        let (scheme, rest) = value.split_once("://")?;
        let (authority, path) = rest.split_once('/')?;
        let authority = authority.strip_suffix(":443").unwrap_or(authority);
        if !scheme.eq_ignore_ascii_case("https") || !authority.eq_ignore_ascii_case(self.host()) {
            return None;
        }
        let (prefix, _) = self.path.rsplit_once('/')?;
        let path = path.strip_prefix(prefix.strip_prefix('/')?)?.strip_prefix('/')?;
        let mut segments = path.split('/');
        if !segments.by_ref().take(MAX_SEGMENTS).all(literal) || segments.next().is_some() {
            return None;
        }
        let url = format!("{}{prefix}/{path}", self.origin);
        (url.len() <= MAX_URL).then_some(url)
    }

    /// Convert validated path arguments into their canonical typed substitutions.
    pub fn substitutions(&self, args: &str) -> Result<BTreeMap<String, Substitution>, Error> {
        let internal = || Error::Builtin(velme_builtins::Error::Internal);
        let values: BTreeMap<String, serde_json::Value> = serde_json::from_str(args).map_err(|_| internal())?;
        values
            .into_iter()
            .map(|(name, value)| {
                let kind = *self.params.get(&name).ok_or_else(internal)?;
                Ok((name, Substitution { kind, value }))
            })
            .collect()
    }

    fn prepare_route(&self, args: &str) -> Result<Route, &'static str> {
        path_args_shape(args)?;
        let args: BTreeMap<String, &RawValue> =
            serde_json::from_str(args).map_err(|_| "Path arguments must be a JSON object.")?;
        if !args.keys().eq(self.params.keys()) {
            return Err("Path arguments must have exactly the template's parameter names.");
        }
        if self
            .binding
            .as_ref()
            .is_some_and(|binding| binding.placement == Placement::Url)
        {
            return Ok(Route::Private);
        }
        let mut path = String::new();
        for segment in self.path.strip_prefix('/').unwrap_or_default().split('/') {
            path.push('/');
            if let Some(name) = placeholder(segment) {
                let (Some(kind), Some(value)) = (self.params.get(name), args.get(name)) else {
                    return Err("Path arguments must have exactly the template's parameter names.");
                };
                kind.encode(value.get(), &mut path)?;
            } else {
                path.push_str(segment);
            }
            if self.origin.len() + path.len() > MAX_URL {
                return Err("The wire URL can be at most 2048 bytes.");
            }
        }
        Ok(Route::Public(path))
    }
}

/// The declared type of a whole-segment substitution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Param {
    /// A canonical integer through 2⁵³ − 1.
    Uint,
    /// An escaped text segment.
    Text,
}

impl Param {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "uint" => Some(Self::Uint),
            "text" => Some(Self::Text),
            _ => None,
        }
    }

    /// The name used in the public template.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Uint => "uint",
            Self::Text => "text",
        }
    }

    fn encode(self, raw: &str, url: &mut String) -> Result<(), &'static str> {
        match self {
            Self::Uint => {
                if !raw.bytes().all(|byte| byte.is_ascii_digit()) || !raw.parse::<u64>().is_ok_and(|n| n < (1 << 53)) {
                    return Err("A uint path argument must be a canonical integer from 0 through 2^53 - 1.");
                }
                url.push_str(raw);
            }
            Self::Text => {
                let text: String = serde_json::from_str(raw).map_err(|_| "A text path argument must be a string.")?;
                if !(1..=256).contains(&text.len())
                    || matches!(text.as_str(), "." | "..")
                    || text
                        .chars()
                        .any(|c| c.is_control() || ":/?#[]@!$&'()*+,;=%\\".contains(c))
                {
                    return Err("A text path argument must be a safe single segment of 1–256 UTF-8 bytes.");
                }
                for byte in text.bytes() {
                    if unreserved(byte) {
                        url.push(char::from(byte));
                    } else {
                        let _ = write!(url, "%{byte:02X}");
                    }
                }
            }
        }
        Ok(())
    }
}

/// The name and placement of a credential, without its value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Binding {
    /// The user-store name.
    pub secret: String,
    /// The field that carries the credential.
    #[serde(rename = "as")]
    pub placement: Placement,
}

/// How the host attaches a send credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// Authorization bearer token.
    Bearer,
    /// Lowercase custom header name.
    Header(String),
    /// The secret is the whole URL.
    Url,
}

impl Placement {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        if text == "url" {
            return Some(Self::Url);
        }
        match FetchAuthPlacement::parse(text)? {
            FetchAuthPlacement::Bearer => Some(Self::Bearer),
            FetchAuthPlacement::Header(name) if !matches!(name.as_str(), "content-type" | "idempotency-key") => {
                Some(Self::Header(name))
            }
            _ => None,
        }
    }
}

impl fmt::Display for Placement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bearer => f.write_str("bearer"),
            Self::Header(name) => write!(f, "header:{name}"),
            Self::Url => f.write_str("url"),
        }
    }
}

impl serde::Serialize for Placement {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

pub(crate) fn valid_origin(origin: &str) -> bool {
    let Some(host) = origin.strip_prefix("https://") else {
        return false;
    };
    let last = host.rsplit('.').next().unwrap_or_default();
    host.len() <= 253
        && !last.bytes().all(|b| b.is_ascii_digit())
        // Refuse alternative IPv4 spellings that a URL implementation could reinterpret.
        && !last.strip_prefix("0x").is_some_and(|tail| tail.bytes().all(|b| b.is_ascii_hexdigit()))
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn placeholder(segment: &str) -> Option<&str> {
    segment.strip_prefix('{')?.strip_suffix('}')
}

fn literal(segment: &str) -> bool {
    !segment.is_empty() && !matches!(segment, "." | "..") && segment.bytes().all(unreserved)
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)
}

pub(crate) fn metadata_host(host: &str) -> bool {
    METADATA_HOSTS
        .iter()
        .any(|name| host.trim_end_matches('.').eq_ignore_ascii_case(name))
}

/// Apply the name portion of the fixed outbound floor before DNS.
pub fn vet_host(host: &str) -> Result<(), Error> {
    if metadata_host(host) {
        return Err(Error::out_of_scope(
            CAPABILITY,
            host,
            "the host is refused by the fixed floor",
            None,
        ));
    }
    Ok(())
}

/// Sanitized policy refusal for an already prepared outbound request.
pub fn dns_policy_refusal(label: &str) -> Error {
    Error::out_of_scope(CAPABILITY, label, DNS_POLICY_REASON, None)
}

pub(crate) const DNS_POLICY_REASON: &str = "the destination failed the DNS address policy";

/// Check the entire injected DNS answer and pin its first address, without fallback.
pub fn vet_addresses(host: &str, addresses: &[IpAddr]) -> Result<IpAddr, Error> {
    let refuse = |reason| Error::out_of_scope(CAPABILITY, host, reason, None);
    vet_host(host)?;
    let [first, ..] = addresses else {
        return Err(refuse("DNS must return from 1 to 32 addresses"));
    };
    if addresses.len() > 32 {
        return Err(refuse("DNS must return from 1 to 32 addresses"));
    }
    if !addresses.iter().copied().all(public_unicast) {
        return Err(refuse("DNS returned an address outside public unicast"));
    }
    Ok(*first)
}

fn public_unicast(address: IpAddr) -> bool {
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

pub use velme_runtime_core::send::{
    Approval, ApprovalUnavailable, Authority, Delivery, DispatchFact, GateClosure, Invocation, LiveSend, SendAnswer,
    SendExecution, SendRefusal, Stop,
};

/// Paths in staged batch order, following source bindings and collection items.
pub fn invocation_order(run: &crate::GoalRun) -> Vec<Vec<velme_builtins::effect::InvocationStep>> {
    use velme_builtins::effect::InvocationStep;

    fn visit(run: &crate::GoalRun, path: &mut Vec<InvocationStep>, paths: &mut Vec<Vec<InvocationStep>>) {
        paths.push(path.clone());
        for call in &run.calls {
            if let Some(child) = &call.run {
                let length = path.len();
                path.push(InvocationStep::Binding(call.binding.clone()));
                if let Some(index) = call.index {
                    path.push(InvocationStep::Index(index));
                }
                visit(child, path, paths);
                path.truncate(length);
            }
        }
    }
    let mut paths = Vec::new();
    visit(run, &mut Vec::new(), &mut paths);
    paths
}

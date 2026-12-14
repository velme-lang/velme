//! Dedicated velme-web/1 port (R-SEC-22). Only metadata is JSON. Transfer the body separately.

use super::*;

const METADATA_BYTES: usize = 4096;

pub(super) fn floor_ms(duration: Duration) -> Duration {
    duration - Duration::from_nanos(u64::from(duration.subsec_nanos() % 1_000_000))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
struct Decimal(u64);

impl TryFrom<String> for Decimal {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        match text.parse::<u64>() {
            Ok(value) if value.to_string() == text => Ok(Self(value)),
            _ => Err("invalid identifier"),
        }
    }
}

impl From<Decimal> for String {
    fn from(value: Decimal) -> String {
        value.0.to_string()
    }
}

type Build = (Decimal, Decimal);
type Ticket = (Build, Decimal, u32, u8);

impl From<BuildId> for Build {
    fn from(id: BuildId) -> Self {
        (Decimal(id.worker), Decimal(id.serial))
    }
}

impl From<Build> for BuildId {
    fn from((worker, serial): Build) -> Self {
        Self {
            worker: worker.0,
            serial: serial.0,
        }
    }
}

impl From<AttemptId> for Ticket {
    fn from(id: AttemptId) -> Self {
        (id.build.into(), Decimal(id.revision), id.stage, id.attempt)
    }
}

#[derive(Deserialize)]
#[serde(tag = "tag", rename_all = "snake_case", deny_unknown_fields)]
enum Incoming {
    Bind {
        protocol: String,
        release: String,
        worker: Decimal,
    },
    Approve {
        build: Build,
        revision: Decimal,
        key_generation: Decimal,
        tuple: Tuple,
    },
    Reply {
        id: Ticket,
        outcome: Outcome,
    },
    Revoke {
        build: Build,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Success {},
    Http { status: u16, retry_after_ms: Option<u16> },
    ReplyTooLarge {},
    Unavailable {},
    Timeout {},
    CredentialEcho {},
    Malformed {},
}

impl Outcome {
    fn screened(self, body: Vec<u8>) -> Screened {
        if !body.is_empty() && !matches!(self, Self::Success {}) {
            return Screened::Malformed;
        }
        match self {
            Self::Success {} => Screened::Success(body),
            Self::Http { status, retry_after_ms } if retry_after_ms.is_none_or(|ms| ms <= 30_000) => Screened::Http {
                status,
                retry_after: retry_after_ms.map(|ms| Duration::from_millis(u64::from(ms))),
            },
            Self::ReplyTooLarge {} => Screened::ReplyTooLarge,
            Self::Unavailable {} => Screened::Unavailable,
            Self::Timeout {} => Screened::Timeout,
            Self::CredentialEcho {} => Screened::CredentialEcho,
            Self::Malformed {} | Self::Http { .. } => Screened::Malformed,
        }
    }
}

fn parse(metadata: &[u8]) -> Result<Incoming, HostTag> {
    if metadata.len() > METADATA_BYTES {
        return Err(HostTag::MalformedProtocol);
    }
    let text = std::str::from_utf8(metadata).map_err(|_| HostTag::MalformedProtocol)?;
    velme_ir::from_json_str_within(text, 8).map_err(|_| HostTag::MalformedProtocol)
}

impl ProviderExchange {
    /// Bind once on a fresh dedicated port, against the same trusted release id as Adapter.
    pub fn bind(release: &str, metadata: &[u8], clock: Arc<dyn Clock>) -> Result<Self, HostTag> {
        match parse(metadata)? {
            Incoming::Bind {
                protocol,
                release: supplied,
                worker,
            } if protocol == crate::PROTOCOL && !release.is_empty() && supplied == release => {
                Ok(Self::new(worker.0, clock))
            }
            _ => Err(HostTag::MalformedProtocol),
        }
    }

    /// Consume one controller frame. Only a matching approval yields a provider. During a build,
    /// take_terminal is the sole diagnostic channel for malformed messages.
    pub fn handle(
        &mut self,
        metadata: &[u8],
        body: Vec<u8>,
        version: LanguageVersion,
    ) -> Result<Option<BrowserProvider>, HostTag> {
        match parse(metadata) {
            Ok(Incoming::Approve {
                build,
                revision,
                key_generation,
                tuple,
            }) if body.is_empty() => {
                let Some(shown) = &self.disclosed else { return Ok(None) };
                if shown.build != build.into() {
                    return Ok(None);
                }
                if (shown.scope.revision, shown.scope.key_generation, shown.scope.tuple)
                    == (revision.0, key_generation.0, tuple)
                {
                    return self.authorize(shown.clone(), version).map(Some);
                }
            }
            Ok(Incoming::Revoke { build }) if body.is_empty() => {
                let id = BuildId::from(build);
                if self.disclosed.as_ref().is_some_and(|d| d.build == id)
                    || self
                        .shared
                        .lock()
                        .build
                        .as_ref()
                        .is_some_and(|b| b.disclosure.build == id)
                {
                    self.invalidate();
                }
                return Ok(None);
            }
            Ok(Incoming::Reply {
                id: (build, revision, stage, attempt),
                outcome,
            }) if stage > 0 && (1..=Limits::default().attempts).contains(&attempt) => {
                let id = AttemptId {
                    build: build.into(),
                    revision: revision.0,
                    stage,
                    attempt,
                };
                self.receive(id, outcome.screened(body));
                return Ok(None);
            }
            _ => {}
        }
        self.disclosed = None;
        if self.shared.lock().build.is_some() {
            self.stop(HostTag::MalformedProtocol);
            Ok(None)
        } else {
            Err(HostTag::MalformedProtocol)
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "tag", rename_all = "snake_case")]
enum Outgoing {
    Disclose {
        build: Build,
        revision: Decimal,
        key_generation: Decimal,
        tuple: Tuple,
        target: Target,
        data: &'static str,
        charge_notice: &'static str,
        max_calls_per_build: u32,
        attempts: u8,
        build_ms: u128,
        attempt_ms: u128,
        request_bytes: usize,
        reply_bytes: usize,
        output_tokens: u32,
    },
    Dispatch {
        id: Ticket,
        tuple: Tuple,
        method: &'static str,
        target: Target,
        timeout_ms: u128,
    },
    Terminal {
        build: Build,
        abort: Option<Ticket>,
        code: &'static str,
    },
}

impl Outgoing {
    fn encode(self) -> Result<String, HostTag> {
        let text = velme_ir::to_canonical_string(&self).map_err(|_| HostTag::MalformedProtocol)?;
        if text.len() > METADATA_BYTES {
            return Err(HostTag::BrowserResourceLimit);
        }
        Ok(text)
    }
}

impl Disclosure {
    /// Public approval fields only. The options and the frozen source stay in the Worker.
    pub fn metadata(&self) -> Result<String, HostTag> {
        Outgoing::Disclose {
            build: self.build.into(),
            revision: Decimal(self.scope.revision),
            key_generation: Decimal(self.scope.key_generation),
            tuple: self.scope.tuple,
            target: self.target,
            data: self.data,
            charge_notice: self.charge_notice,
            max_calls_per_build: self.scope.options.max_calls_per_build,
            attempts: self.limits.attempts,
            build_ms: self.limits.build.as_millis(),
            attempt_ms: self.limits.attempt.as_millis(),
            request_bytes: self.limits.request_bytes,
            reply_bytes: self.limits.reply_bytes,
            output_tokens: self.limits.output_tokens,
        }
        .encode()
    }
}

impl Outbound {
    /// Pair this metadata with the original body bytes, without transcoding the JSON.
    pub fn metadata(&self) -> Result<String, HostTag> {
        if self.target != self.tuple.target() || self.headers != self.target.headers || self.method != "POST" {
            return Err(HostTag::MalformedProtocol);
        }
        Outgoing::Dispatch {
            id: self.id.into(),
            tuple: self.tuple,
            target: self.target,
            method: self.method,
            timeout_ms: self.timeout.as_millis(),
        }
        .encode()
    }
}

impl Terminal {
    /// A single safe host outcome. The controller revokes authority before aborting Fetch.
    pub fn metadata(&self) -> Result<String, HostTag> {
        Outgoing::Terminal {
            build: self.build.into(),
            abort: self.abort.map(Into::into),
            code: self.tag.as_str(),
        }
        .encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_width_build_serial() {
        let id = BuildId {
            worker: u64::MAX - 1,
            serial: u64::MAX,
        };
        let encoded = velme_ir::to_canonical_string(&Build::from(id)).expect("wire build");
        assert_eq!(encoded, r#"["18446744073709551614","18446744073709551615"]"#);
        let revoke = format!(r#"{{"tag":"revoke","build":{encoded}}}"#);
        let Incoming::Revoke { build } = parse(revoke.as_bytes()).expect("revoke") else {
            panic!("expected revocation")
        };
        assert_eq!(BuildId::from(build), id);
    }
}

//! Portable artifact codecs and build store ports.
use std::{fmt, io, path::PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use velme_builtins::limits::MIB;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::limits::MAX_IR_BYTES;
use velme_ir::{
    API_IR_VERSION, CanonicalError, Fingerprint, Goal, MAX_JSON_DEPTH, ParseError, ReservedKeys, ValidIr,
    from_json_str_within, to_canonical_string,
};

use crate::artifact::{Artifact, Manifest};
use crate::lock::{Lock, LockError};

/// The largest artifact file read: its IR, which re-validation limits to [`MAX_IR_BYTES`] (`compiler/21` §7), and
/// room for the manifest (R-ART-10). A longer file is no artifact, and is not read past this.
pub const MAX_ARTIFACT_BYTES: u64 = MAX_IR_BYTES as u64 + MIB / 16;

/// The document as written: [`Artifact`], borrowing an already validated goal.
#[derive(Serialize)]
struct Document<'a> {
    manifest: &'a Manifest,
    ir: &'a Goal,
}

/// Encodes an artifact in the same canonical form both hosts load.
pub fn encode(manifest: &Manifest, ir: &ValidIr) -> Result<(Fingerprint, String), StoreError> {
    let bytes = to_canonical_string(&Document {
        manifest,
        ir: ir.goal(),
    })
    .map_err(StoreError::Canonical)?;
    // Validation bounds the IR's canonical form, so only an oversized manifest can reach this; `get` would refuse it.
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_ARTIFACT_BYTES) {
        return Err(StoreError::TooLarge { bytes: bytes.len() });
    }
    let id = Fingerprint::of_bytes(bytes.as_bytes());
    // Nothing is stored that `get` would refuse, such as IR nested past what an artifact may hold.
    if let Err(error) = decode(id, &bytes) {
        return Err(StoreError::Unreadable(error.to_string()));
    }
    Ok((id, bytes))
}

/// Checks a stored artifact's size and address before decoding its UTF-8 text.
pub fn read_text(id: Fingerprint, bytes: Vec<u8>) -> Result<String, LoadError> {
    check_address(id, &bytes)?;
    String::from_utf8(bytes).map_err(|error| LoadError::Malformed {
        id,
        reason: error.to_string(),
    })
}

/// Checks an immutable artifact's size, address and UTF-8 without copying it (R-ART-10).
pub fn checked_text(id: Fingerprint, bytes: &[u8]) -> Result<&str, LoadError> {
    check_address(id, bytes)?;
    std::str::from_utf8(bytes).map_err(|error| LoadError::Malformed {
        id,
        reason: error.to_string(),
    })
}

fn check_address(id: Fingerprint, bytes: &[u8]) -> Result<(), LoadError> {
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_ARTIFACT_BYTES) {
        return Err(LoadError::Damaged {
            id,
            reason: format!("is longer than the {MAX_ARTIFACT_BYTES} bytes an artifact may be"),
        });
    }
    let found = Fingerprint::of_bytes(bytes);
    if found != id {
        return Err(LoadError::Corrupt { id, found });
    }
    Ok(())
}

/// Decodes a manifest from address-checked text even if the IR no longer decodes (R-ART-27).
pub fn decode_manifest(id: Fingerprint, text: &str) -> Result<Manifest, LoadError> {
    #[derive(serde::Deserialize)]
    struct Only {
        manifest: Manifest,
        #[allow(dead_code)] // Read past, never used.
        ir: serde::de::IgnoredAny,
    }
    read_document(text, |only: &Only| &only.manifest.ir_version)
        .map(|only| only.manifest)
        .map_err(|e: ParseError| LoadError::Malformed {
            id,
            reason: e.to_string(),
        })
}

/// An artifact document, under the reserved-key rule of the IR version it declares (`language/11` R-TYP-23): read
/// strictly first, so a document below IR `0.5` is refused with the reader's own words.
fn read_document<T: DeserializeOwned + 'static>(text: &str, ir_version: impl Fn(&T) -> &str) -> Result<T, ParseError> {
    match from_json_str_within(text, MAX_ARTIFACT_DEPTH, ReservedKeys::Reject) {
        Err(refused @ ParseError::ReservedKey { .. }) => {
            match from_json_str_within(text, MAX_ARTIFACT_DEPTH, ReservedKeys::Ordinary) {
                Ok(document) if ir_version(&document) == API_IR_VERSION => Ok(document),
                _ => Err(refused),
            }
        }
        other => other,
    }
}

/// How deep an artifact document nests: its IR's [`MAX_JSON_DEPTH`] levels under the `ir` member (R-ART-10).
const MAX_ARTIFACT_DEPTH: usize = MAX_JSON_DEPTH + 1;

/// The artifact `id` whose bytes are `text`, which must be the canonical JSON the store writes.
pub fn decode(id: Fingerprint, text: &str) -> Result<Artifact, LoadError> {
    let artifact: Artifact =
        read_document(text, |a: &Artifact| &a.ir.ir_version).map_err(|e: ParseError| LoadError::Malformed {
            id,
            reason: e.to_string(),
        })?;
    // The store writes only canonical JSON, so other bytes that hash to their name were put there by hand.
    if to_canonical_string(&artifact).ok().as_deref() != Some(text) {
        return Err(LoadError::Damaged {
            id,
            reason: "isn't in the canonical form the store writes".to_owned(),
        });
    }
    Ok(artifact)
}

/// Why an artifact could not be stored.
#[derive(Debug)]
pub enum StoreError {
    /// The artifact has no canonical JSON.
    Canonical(CanonicalError),
    /// Its canonical JSON is longer than [`MAX_ARTIFACT_BYTES`], so `get` would refuse it.
    TooLarge {
        /// Its length.
        bytes: usize,
    },
    /// Its canonical JSON is something `get` would refuse to read back, such as IR nested deeper than an artifact may
    /// hold; why.
    Unreadable(String),
    /// Writing it failed, or its name holds something that isn't a readable regular file, or a store directory is a
    /// link: `VL0901` (R-ART-09).
    Io(io::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Canonical(error) => write!(f, "the artifact has no canonical form: {error}"),
            Self::TooLarge { bytes } => write!(
                f,
                "the artifact is {bytes} bytes long; at most {MAX_ARTIFACT_BYTES} are stored"
            ),
            Self::Unreadable(reason) => write!(f, "the artifact could not be read back: {reason}"),
            Self::Io(error) => write!(f, "the artifact could not be written: {error}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Why a stored artifact could not be read (`runtime/32` R-ART-10).
#[derive(Debug)]
pub enum LoadError {
    /// There is no file for it: `VL0701`.
    Unavailable {
        /// The artifact asked for.
        id: Fingerprint,
    },
    /// The file is there but could not be read, or is not a regular file, or the store's directory is a link:
    /// `VL0901`.
    Unreadable {
        /// The artifact's file.
        path: PathBuf,
        /// Why it could not be read.
        error: io::Error,
    },
    /// The file's bytes no longer hash to its name: `VL0703`.
    Corrupt {
        /// The artifact asked for.
        id: Fingerprint,
        /// What the bytes hash to.
        found: Fingerprint,
    },
    /// The file is longer than any artifact, or its bytes hash to its name but aren't the canonical JSON the store
    /// writes: `VL0703`.
    Damaged {
        /// The artifact asked for.
        id: Fingerprint,
        /// What is wrong with the file, completing "artifact … ".
        reason: String,
    },
    /// The bytes match their hash but are not an artifact document of this format, which fails re-validation: the
    /// lock entry is stale, `VL0702` (R-ART-14, D-86).
    Malformed {
        /// The artifact asked for.
        id: Fingerprint,
        /// What is wrong with it.
        reason: String,
    },
}

impl LoadError {
    /// The diagnostic code.
    pub fn code(&self) -> Code {
        match self {
            Self::Unavailable { .. } => Code::ArtifactUnavailable,
            Self::Unreadable { .. } => Code::FileError,
            Self::Corrupt { .. } | Self::Damaged { .. } => Code::ArtifactCorrupt,
            Self::Malformed { .. } => Code::LockStale,
        }
    }

    /// The failure to load the artifact of the goal `goal` declared at `span`, worded as in `reference/90`.
    pub fn diagnostic(&self, goal: &str, span: Span) -> Diagnostic {
        match self {
            Self::Unavailable { id } => Diagnostic::new(
                self.code(),
                span,
                format!("The built version of `{goal}` is missing — run `velme build`."),
            )
            .with_note(format!("there is no file for artifact {id}")),
            Self::Unreadable { path, error } => {
                Diagnostic::new(self.code(), span, format!("I couldn't open `{}`.", path.display()))
                    .with_note(format!("it holds the built version of `{goal}`: {error}"))
            }
            Self::Corrupt { id, found } => Diagnostic::new(
                self.code(),
                span,
                format!("The built version of `{goal}` was changed or damaged."),
            )
            .with_note(format!("artifact {id} now hashes to {found}")),
            Self::Damaged { id, reason } => Diagnostic::new(
                self.code(),
                span,
                format!("The built version of `{goal}` was changed or damaged."),
            )
            .with_note(format!("artifact {id} {reason}")),
            Self::Malformed { id, reason } => Diagnostic::new(
                self.code(),
                span,
                format!("`{goal}` changed since it was last built — run `velme build`."),
            )
            .with_note(format!("artifact {id} is not a valid artifact: {reason}")),
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable { id } => write!(f, "artifact {id} is not in the store"),
            Self::Unreadable { path, error } => write!(f, "`{}` could not be read: {error}", path.display()),
            Self::Corrupt { id, found } => write!(f, "artifact {id} is corrupt: its bytes hash to {found}"),
            Self::Damaged { id, reason } => write!(f, "artifact {id} is corrupt: it {reason}"),
            Self::Malformed { id, reason } => write!(f, "artifact {id} is not a valid artifact: {reason}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Reads committed artifacts. The manifest is only used to explain staleness.
pub trait ArtifactReader: Sync {
    /// Reserves space for the artifact during locked validation. Native readers need no extra ledger.
    fn reserve_validation(&self, _id: Fingerprint) -> Result<Option<Box<dyn ValidationReservation + '_>>, LoadError> {
        Ok(None)
    }
    /// Loads an artifact by its exact address, after checking that its bytes match that address.
    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError>;
    /// Loads an artifact for the details of a staleness diagnostic. A host may omit this optional work.
    fn get_for_staleness(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.get(id)
    }
    /// Reads only the manifest for a diagnostic or a store lookup.
    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError>;
}

/// A host's working-space reservation for decoding and validating one locked artifact.
pub trait ValidationReservation {
    /// Keeps the space for the validated artifact when the host will retain it.
    fn retain(self: Box<Self>);
}

/// Publication can fail with a file diagnostic or a terminal host outcome (R-CMP-20, D-295).
#[derive(Debug)]
pub enum PublishError<E> {
    /// An ordinary lock write failure.
    Io(io::Error),
    /// The host refused the generation before publication.
    Host(E),
}

impl<E> From<io::Error> for PublishError<E> {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// One build's store view. The host defines when staged artifacts become visible (R-CMP-20).
pub trait BuildStore: ArtifactReader {
    /// Terminal host outcome, uninhabited for native builds (D-295).
    type Rejection;

    /// Reads the current project lock, if present.
    fn lock(&self) -> Result<Option<Lock>, LockError>;
    /// Enumerates committed artifacts under the given synthesis key in store order.
    fn candidates(&self, key: Fingerprint) -> Vec<Fingerprint>;
    /// Records that a cached artifact was used, for hosts that track recency.
    fn touch(&self, id: Fingerprint);
    /// Stages a candidate that already passed verification.
    fn stage(&mut self, manifest: &Manifest, ir: &ValidIr) -> Result<Fingerprint, StoreError>;

    /// Completes an authoring build. Returns true when a changed lock was published.
    fn publish(&mut self, lock: &Lock, changed: bool, successful: bool) -> Result<bool, PublishError<Self::Rejection>>;
}

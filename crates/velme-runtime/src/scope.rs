//! Where `read` and `write` reach on disk (`tooling/41` R-SEC-14, `runtime/30` R-RUN-32–34, D-173, D-200, D-201). An
//! operation path is first checked against the grant and the fixed floor from its text alone; such a refusal depends
//! only on the arguments. The path is then reached from its grant's directory by handle, one component at a time, never
//! following a link unless `read_follow_symlinks` or `write_follow_symlinks` lets it, and then only to a target inside
//! a grant of the same capability, which is itself walked by handle from that grant's directory. A refusal found while
//! walking depends on the file system. A relative grant's own components are walked from the project root the same way,
//! so a committed `data -> /` is not project data (D-200).
//!
//! The walk uses `cap-std`'s handle-relative `Dir` with no-follow opens on every platform (D-201), so the path checked
//! is the path used. A write also compares what it reaches with the project's own `velme.toml`, `velme.lock` and
//! `.velme/` by file identity, which catches spellings the text check can't see (a link, an 8.3 short name).

use std::cell::Cell;
use std::io::Read as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cap_fs_ext::{DirExt as _, FollowSymlinks, MetadataExt as _, OpenOptionsFollowExt as _, OpenOptionsSyncExt as _};
use cap_std::fs::{Dir, File, OpenOptions, Permissions};
use unicode_normalization::UnicodeNormalization as _;
use velme_builtins::Value;
use velme_builtins::execution::{Error, Failure};
use velme_builtins::limits::MAX_LIST_SIZE;

use crate::HostFiles;
use crate::config::EffectConfig;

/// The most bytes an operation path may have (the fixed floor, R-SEC-14).
pub(crate) const MAX_PATH_BYTES: usize = 1024;

/// Makes temporary names unique within this process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The capability an operation path is checked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Capability {
    Read,
    Write,
}

impl Capability {
    fn name(self) -> &'static str {
        match self {
            Capability::Read => "read",
            Capability::Write => "write",
        }
    }
}

/// Why a path is out of scope (`VL0803`), each with its own reason and help (D-201).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    Empty,
    TooLong,
    DotDot,
    /// `\`, `:` (other than a drive letter's), `<`, `>`, `"`, `|`, `?`, `*`, or a control or Unicode format character.
    Characters,
    /// A name Windows reads differently: ending in a dot or space, or a device name such as `CON`.
    WindowsName,
    Outside,
    Protected,
    HostFile,
    /// A link while the capability's follow option is off.
    Link,
    /// A link whose target isn't inside a grant of the capability, can't be resolved, or changed while it was walked.
    LinkOutside,
}

impl Refusal {
    /// The reason clause and the help line of a `VL0803` for `capability`.
    pub(crate) fn words(self, capability: Capability) -> (String, Option<String>) {
        let cap = capability.name();
        match self {
            Refusal::Empty => ("a path can't be empty".into(), None),
            Refusal::TooLong => (format!("a path can be at most {MAX_PATH_BYTES} bytes"), None),
            Refusal::DotDot => (
                "a path can't contain `..`".into(),
                Some("Name it from the project root, or from inside an absolute grant, without `..`.".into()),
            ),
            Refusal::Characters => (
                "a path can't contain `\\`, `:`, `<`, `>`, `\"`, `|`, `?`, `*`, or control or invisible formatting characters"
                    .into(),
                None,
            ),
            Refusal::WindowsName => (
                "a name ending in a dot or a space, or a device name such as `CON` or `NUL`, means something else on \
                 Windows"
                    .into(),
                None,
            ),
            Refusal::Outside => (
                format!("it isn't inside a directory granted to `{cap}` in `velme.toml`"),
                Some(format!(
                    "Add its directory to `{cap}` under `[effects]` in `velme.toml`."
                )),
            ),
            Refusal::Protected => (
                "a goal can never save Velme's own files (`velme.toml`, `velme.lock`, `.velme/` or a `*.velme` file)"
                    .into(),
                None,
            ),
            Refusal::HostFile => ("it is a protected user store or approval update file".into(), None),
            Refusal::Link => (
                format!("it goes through a symbolic link, and `{cap}_follow_symlinks` is off"),
                Some(format!(
                    "Set `{cap}_follow_symlinks = true` under `[effects.options]` to follow links that stay inside a \
                     `{cap}` grant."
                )),
            ),
            Refusal::LinkOutside => (
                format!("it goes through a symbolic link that doesn't lead inside a `{cap}` grant"),
                None,
            ),
        }
    }
}

/// One granted directory: its components, and whether it is under the project root.
#[derive(Debug, Clone)]
struct Grant {
    parts: Vec<String>,
    relative: bool,
    text: String,
}

impl Grant {
    fn new(text: &str) -> Grant {
        Grant {
            parts: text
                .split(['/', '\\'])
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
            relative: crate::config::project_relative_grant(text),
            text: text.to_owned(),
        }
    }
}

/// What a project's approved effect config lets a run's `read` and `write` reach, from its project root, and the limits
/// its effects run under (`tooling/41` R-SEC-14, `runtime/30` R-RUN-31).
#[derive(Debug)]
pub struct Grants {
    root: PathBuf,
    read: Vec<Grant>,
    write: Vec<Grant>,
    read_follow: bool,
    write_follow: bool,
    pub(crate) config: EffectConfig,
    host_files: Arc<HostFiles>,
    #[cfg(all(test, feature = "fetch"))]
    pub(crate) test_fetch_roots: Vec<ureq::tls::Certificate<'static>>,
}

/// An operation path that passed the checks on its text: the path in the grant's form (no `.` or empty components),
/// which grant it is in and its components below that grant's directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Checked {
    pub(crate) text: String,
    grant: usize,
    below: Vec<String>,
}

/// Why a path couldn't be reached.
#[derive(Debug)]
enum Reach {
    /// A component isn't there.
    Missing,
    /// A component that should be a directory isn't one.
    NotDir,
    /// Refused while walking: a link, or a protected file reached another way.
    Refused(Refusal),
    /// The file system refused.
    Failed(std::io::Error),
}

/// How the commit of a run's staged files failed (`runtime/30` R-RUN-34).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommitError {
    /// The watchdog stopped publication.
    Stopped,
    /// `path` reaches the same file as `first`, staged earlier, with a different text: `VL0612`, nothing written.
    Conflict { first: String, path: String },
    /// The path was refused when walked again: `VL0803`, nothing written.
    OutOfScope(String, Refusal),
    /// A protected host file reached at the final rename.
    HostFile { path: String, saved: Vec<String> },
    /// A temporary write or publication failed: `VL0608`. `saved` lists the files already renamed into place.
    Failed {
        path: String,
        reason: String,
        saved: Vec<String>,
    },
    /// Publication succeeded, but removing its set-asides failed.
    Cleanup {
        saved: Vec<String>,
        remaining: Vec<Unrestored>,
    },
    /// A commit failure followed by an incomplete restoration (D-273).
    Rollback {
        cause: Box<Self>,
        unrestored: Vec<Unrestored>,
    },
}

/// The local publication boundary of an evaluated live send root (D-288).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationState {
    /// Evaluation or consent prevented publication.
    NotStarted,
    /// Publication reached its commit point, even if cleanup failed.
    Committed,
    /// Publication failed before commit and recovery restored the prior state.
    RolledBack,
    /// Precommit recovery left unresolved paths.
    Incomplete,
}

impl PublicationState {
    /// Stable report spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Committed => "committed",
            Self::RolledBack => "rolled_back",
            Self::Incomplete => "incomplete",
        }
    }
}

/// A destination whose pre-commit state could not be restored (R-RUN-34).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unrestored {
    pub(crate) path: String,
    pub(crate) set_aside: Option<PathBuf>,
}

/// What an entry in a directory is, as its entry says without following a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Missing,
    Link,
    Dir,
    File,
    Other,
}

/// An open directory and the path it was reached by, for resolving a link in it.
#[derive(Debug)]
struct Open {
    dir: Dir,
    path: PathBuf,
}

/// A file's identity: device and inode on Unix, volume and file index on Windows.
type Identity = (u64, u64);

/// The identities of the project's own files, which a write may never reach under any spelling (D-201).
#[derive(Debug, Default)]
struct Guard {
    files: Vec<Identity>,
    velme_dir: Option<Identity>,
}

impl Guard {
    /// Whether the directory `open` is a `.velme` directory or inside one: the project's own by identity, or any
    /// project's by the names of the path it resolves to, which on Windows are the long names, so a short name such as
    /// `VELME~1` doesn't get past (RR1, RR2, D-201). The walk stays by handle; this only refuses.
    fn holds(&self, open: &Open) -> bool {
        let identity = open.dir.dir_metadata().ok().map(|m| (m.dev(), m.ino()));
        (self.velme_dir.is_some() && identity == self.velme_dir)
            || std::fs::canonicalize(&open.path).is_ok_and(|resolved| {
                resolved
                    .components()
                    .any(|c| c.as_os_str().to_str().is_some_and(|name| fold(name) == ".velme"))
            })
    }
}

/// A file written to its temporary name in the first phase of a commit.
#[derive(Debug)]
struct Staged {
    /// The directory it goes in, reached by handle.
    dir: Open,
    temp: String,
    /// Its final name there.
    name: String,
    /// The file it resolves to: its directory's identity and its folded name (RR3).
    key: (Identity, String),
    /// The path it was staged as.
    path: String,
    text: Arc<str>,
    /// Permissions to give it after the rename: a replaced read-only file's, off Unix (RR5).
    after: Option<Permissions>,
}

struct Publication {
    staged: Staged,
    original: Option<SetAside>,
    output: Option<Identity>,
    renamed: bool,
}

struct SetAside {
    temp: String,
    // Keep the inode alive until the set-aside entry has been restored or discarded.
    file: File,
    id: Identity,
    linked: bool,
}

enum PublishError {
    Stopped,
    Protected,
    Io(std::io::Error),
}

impl From<std::io::Error> for PublishError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// `text` under NFKC and Unicode default case folding, then NFKC again: how protected names and staged paths are
/// compared, so no spelling a case-insensitive file system treats as the same name gets past (D-201).
pub(crate) fn fold(text: &str) -> String {
    let normal: String = text.nfkc().collect();
    caseless::default_case_fold_str(&normal).nfkc().collect()
}

/// Whether a write to `parts` names a protected file: `velme.toml`, `velme.lock`, anything under `.velme/` or a `*.velme`
/// file, compared under [`fold`] (R-SEC-14, D-200, D-201).
pub(crate) fn protected(parts: &[impl AsRef<str>]) -> bool {
    let folded: Vec<String> = parts.iter().map(|p| fold(p.as_ref())).collect();
    let last = folded.last().map(String::as_str).unwrap_or_default();
    folded.iter().any(|p| p == ".velme") || last == "velme.toml" || last == "velme.lock" || last.ends_with(".velme")
}

/// Why the path component `part` is refused on its own, if it is: a character a path can't hold, or a name Windows reads
/// differently. Applied on every platform, so a path means the same everywhere (D-201).
fn component_refusal(part: &str) -> Option<Refusal> {
    if part.contains(['\\', ':', '<', '>', '"', '|', '?', '*']) || crate::config::has_forbidden_chars(part) {
        return Some(Refusal::Characters);
    }
    if part.ends_with(['.', ' ']) || device_name(part) {
        return Some(Refusal::WindowsName);
    }
    None
}

/// Whether `part` is a Windows device name, with or without an extension: `CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`,
/// `LPT0`–`LPT9` (superscript digits too), `CONIN$` or `CONOUT$`, in any case.
fn device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut chars = n.chars();
            matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

/// Whether `part` is a drive prefix such as `C:`, allowed only as the first component of an absolute path.
fn drive(part: &str) -> bool {
    matches!(part.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic())
}

impl Grants {
    /// The grants of `config` for the project at `root`.
    pub fn new(config: EffectConfig, root: PathBuf) -> Grants {
        let flag = |key: &str| {
            config
                .options
                .get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        Grants {
            root,
            read: config.read.iter().map(|g| Grant::new(g)).collect(),
            write: config.write.iter().map(|g| Grant::new(g)).collect(),
            read_follow: flag("read_follow_symlinks"),
            write_follow: flag("write_follow_symlinks"),
            config,
            host_files: Arc::default(),
            #[cfg(all(test, feature = "fetch"))]
            test_fetch_roots: Vec::new(),
        }
    }

    /// The limit `key` of `[effects.limits]`, resolved.
    /// Enforce the CLI's user store floor for this run (R-SEC-20, D-271).
    pub fn with_host_files(mut self, host_files: Arc<HostFiles>) -> Self {
        self.host_files = host_files;
        self
    }

    pub(crate) fn limit(&self, key: &str) -> u64 {
        self.config.limits.get(key).copied().unwrap_or(u64::MAX)
    }

    fn grants(&self, capability: Capability) -> &[Grant] {
        match capability {
            Capability::Read => &self.read,
            Capability::Write => &self.write,
        }
    }

    fn follows(&self, capability: Capability) -> bool {
        match capability {
            Capability::Read => self.read_follow,
            Capability::Write => self.write_follow,
        }
    }

    /// `path` checked from its text alone (R-SEC-14, D-201): not empty, at most [`MAX_PATH_BYTES`], no `..` component,
    /// no component [`component_refusal`] refuses, project-relative or absolute inside an absolute grant, inside a
    /// granted directory of `capability` (strictly inside for a write, which names a file), and for a write not a
    /// protected name under [`fold`].
    pub(crate) fn check(&self, capability: Capability, path: &str) -> Result<Checked, Refusal> {
        if path.is_empty() {
            return Err(Refusal::Empty);
        }
        if path.len() > MAX_PATH_BYTES {
            return Err(Refusal::TooLong);
        }
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        if parts.contains(&"..") {
            return Err(Refusal::DotDot);
        }
        if parts.is_empty() {
            return Err(Refusal::Outside);
        }
        let relative = crate::config::project_relative_grant(path);
        for (i, part) in parts.iter().enumerate() {
            let drive_letter = i == 0 && !relative && !path.starts_with('/') && drive(part);
            if !drive_letter && let Some(refusal) = component_refusal(part) {
                return Err(refusal);
            }
        }
        if capability == Capability::Write && protected(&parts) {
            return Err(Refusal::Protected);
        }
        let write = capability == Capability::Write;
        let (grant, below) = self
            .grants(capability)
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.relative == relative
                    && (g.parts.len() < parts.len() || (!write && g.parts.len() == parts.len()))
                    && g.parts.iter().zip(&parts).all(|(a, b)| a.as_str() == *b)
            })
            .max_by_key(|(_, g)| g.parts.len())
            .map(|(i, g)| (i, parts.iter().skip(g.parts.len()).map(|p| (*p).to_owned()).collect()))
            .ok_or(Refusal::Outside)?;
        let joined = parts.join("/");
        let text = if path.starts_with('/') {
            format!("/{joined}")
        } else {
            joined
        };
        Ok(Checked { text, grant, below })
    }

    /// The directory of grant `grant` of `capability`, opened by handle: a relative grant's components walked from the
    /// project root, an absolute grant opened as the user approved it. With `created`, missing directories of a relative
    /// grant are made. `strict` refuses any link, as when walking a link's resolved target.
    fn open_grant(
        &self,
        capability: Capability,
        grant: usize,
        strict: bool,
        created: Option<&mut Vec<CreatedDir>>,
        guard: Option<&Guard>,
    ) -> Result<Open, Reach> {
        let grant = self
            .grants(capability)
            .get(grant)
            .ok_or(Reach::Refused(Refusal::Outside))?;
        if grant.relative {
            let root = Open {
                dir: Dir::open_ambient_dir(&self.root, cap_std::ambient_authority()).map_err(Reach::Failed)?,
                path: self.root.clone(),
            };
            self.walk(capability, root, &grant.parts, strict, created, guard)
        } else {
            let open = match Dir::open_ambient_dir(&grant.text, cap_std::ambient_authority()) {
                Ok(dir) => Open {
                    dir,
                    path: PathBuf::from(&grant.text),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Reach::Missing),
                Err(e) => return Err(Reach::Failed(e)),
            };
            // An absolute grant is opened as approved, links in it followed, so where it leads is checked (RR1).
            if guard.is_some_and(|guard| guard.holds(&open)) {
                return Err(Reach::Refused(Refusal::Protected));
            }
            Ok(open)
        }
    }

    /// The directory `names` below `open`, reached one component at a time without following a link. A link is
    /// followed only as [`Grants::resolve`] allows, and never when `strict`. With `created`, a missing directory is made
    /// and listed there, its parent first. With `guard`, reaching a `.velme/` directory under any name is refused.
    fn walk(
        &self,
        capability: Capability,
        mut open: Open,
        names: &[String],
        strict: bool,
        mut created: Option<&mut Vec<CreatedDir>>,
        guard: Option<&Guard>,
    ) -> Result<Open, Reach> {
        for name in names {
            if self.host_files.contains_at(&open.dir, &open.path, name.as_ref()) {
                return Err(Reach::Refused(Refusal::HostFile));
            }
            open = match kind(&open.dir, name).map_err(Reach::Failed)? {
                Entry::Dir => child(&open, name)?,
                Entry::Missing => match created.as_deref_mut() {
                    Some(created) => {
                        open.dir.create_dir(name).map_err(Reach::Failed)?;
                        let made = child(&open, name)?;
                        let meta = made.dir.dir_metadata().map_err(Reach::Failed)?;
                        created.push(CreatedDir {
                            path: open.path.join(name),
                            parent: open.dir,
                            name: name.clone(),
                            id: (meta.dev(), meta.ino()),
                        });
                        made
                    }
                    None => return Err(Reach::Missing),
                },
                Entry::Link if strict => return Err(Reach::Refused(Refusal::LinkOutside)),
                Entry::Link => {
                    let (grant, below) = self.resolve(capability, &open.path.join(name))?;
                    if capability == Capability::Write && below.iter().any(|p| fold(p) == ".velme") {
                        return Err(Reach::Refused(Refusal::Protected));
                    }
                    let base = self.open_grant(capability, grant, true, None, guard)?;
                    self.walk(capability, base, &below, true, None, guard)?
                }
                Entry::File | Entry::Other => return Err(Reach::NotDir),
            };
            if guard.is_some_and(|guard| guard.holds(&open)) {
                return Err(Reach::Refused(Refusal::Protected));
            }
        }
        Ok(open)
    }

    /// Where the link at `link` leads: the grant of `capability` its target resolves inside and the target's components
    /// below that grant's directory. Refused if the capability's option doesn't follow links, or the target can't be
    /// resolved or lies outside every grant of the capability (R-SEC-14, T-17). The caller walks those components by
    /// handle from the grant's directory, so a link swapped in meanwhile is met and refused.
    fn resolve(&self, capability: Capability, link: &Path) -> Result<(usize, Vec<String>), Reach> {
        if !self.follows(capability) {
            return Err(Reach::Refused(Refusal::Link));
        }
        let outside = Reach::Refused(Refusal::LinkOutside);
        let target = std::fs::canonicalize(link).map_err(|_| Reach::Refused(Refusal::LinkOutside))?;
        let (grant, root) = self
            .roots(capability)
            .into_iter()
            .filter(|(_, root)| target.starts_with(root))
            .max_by_key(|(_, root)| root.components().count())
            .ok_or(outside)?;
        let below = target
            .strip_prefix(&root)
            .map_err(|_| Reach::Refused(Refusal::LinkOutside))?
            .components()
            .map(|c| c.as_os_str().to_str().map(str::to_owned))
            .collect::<Option<Vec<String>>>()
            .ok_or(Reach::Refused(Refusal::LinkOutside))?;
        Ok((grant, below))
    }

    /// Where each grant of `capability` resolves, by index: an absolute one as the user approved it, a relative one only
    /// if none of its own components is a link, since those are never followed from the project root (D-200).
    fn roots(&self, capability: Capability) -> Vec<(usize, PathBuf)> {
        let root = std::fs::canonicalize(&self.root).ok();
        self.grants(capability)
            .iter()
            .enumerate()
            .filter_map(|(i, grant)| {
                let resolved = if grant.relative {
                    let lexical = grant.parts.iter().fold(root.clone()?, |path, part| path.join(part));
                    (std::fs::canonicalize(&lexical).ok()? == lexical).then_some(lexical)
                } else {
                    std::fs::canonicalize(&grant.text).ok()
                }?;
                Some((i, resolved))
            })
            .collect()
    }

    /// The directory holding the file a followed link at `link` leads to, and the file's name there, walked by handle
    /// from the grant it resolves inside. For a write, its components must not be protected (D-201).
    fn resolve_file(
        &self,
        capability: Capability,
        link: &Path,
        guard: Option<&Guard>,
    ) -> Result<(Open, String), Reach> {
        let (grant, below) = self.resolve(capability, link)?;
        if capability == Capability::Write && protected(&below) {
            return Err(Reach::Refused(Refusal::Protected));
        }
        let Some((name, dirs)) = below.split_last() else {
            return Err(Reach::NotDir);
        };
        let base = self.open_grant(capability, grant, true, None, guard)?;
        let dir = self.walk(capability, base, dirs, true, None, guard)?;
        Ok((dir, name.clone()))
    }

    fn follow_file(
        &self,
        capability: Capability,
        dir: &Open,
        name: &str,
        guard: Option<&Guard>,
    ) -> Result<(Open, String), Reach> {
        if self.host_files.contains_at(&dir.dir, &dir.path, name.as_ref()) {
            return Err(Reach::Refused(Refusal::HostFile));
        }
        self.resolve_file(capability, &dir.path.join(name), guard)
    }

    /// `read_text(path)` (`language/14` §6): `nothing` if the file isn't there, `VL0803` outside the grant, `VL0608`
    /// for a file that isn't regular, is past `read_max_bytes` or isn't UTF-8.
    pub(crate) fn read_text(&self, path: &str, accessed: &Cell<bool>) -> Result<Value, Failure> {
        let checked = self
            .check(Capability::Read, path)
            .map_err(|refusal| out_of_scope("read", path, Capability::Read, refusal))?;
        let target = checked.text.as_str();
        if self.host_files.contains(&self.root.join(target)) {
            return Err(out_of_scope("read", target, Capability::Read, Refusal::HostFile));
        }
        let Some((last, dirs)) = checked.below.split_last() else {
            return Err(failed("read", target, "it's a directory, not a file", None));
        };
        let base = self.open_grant(Capability::Read, checked.grant, false, None, None);
        let dir = match base.and_then(|base| self.walk(Capability::Read, base, dirs, false, None, None)) {
            Ok(dir) => dir,
            Err(Reach::Missing | Reach::NotDir) => return Ok(Value::Nothing),
            Err(Reach::Refused(refusal)) => return Err(out_of_scope("read", target, Capability::Read, refusal)),
            Err(Reach::Failed(e)) => return Err(failed("read", target, &io_reason(&e), None)),
        };
        self.read_file(target, dir, last, accessed)
    }

    fn read_file(&self, target: &str, dir: Open, last: &str, accessed: &Cell<bool>) -> Result<Value, Failure> {
        let refused = |refusal| out_of_scope("read", target, Capability::Read, refusal);
        let failed = |reason: &str| failed("read", target, reason, None);
        let (dir, name) = match kind(&dir.dir, last).map_err(|e| failed(&io_reason(&e)))? {
            Entry::Missing => return Ok(Value::Nothing),
            Entry::Link => match self.follow_file(Capability::Read, &dir, last, None) {
                Ok(found) => found,
                Err(Reach::Missing | Reach::NotDir) => return Ok(Value::Nothing),
                Err(Reach::Refused(refusal)) => return Err(refused(refusal)),
                Err(Reach::Failed(e)) => return Err(failed(&io_reason(&e))),
            },
            Entry::File => (dir, last.to_owned()),
            Entry::Dir | Entry::Other => return Err(not_regular(target)),
        };
        if self.host_files.contains_at(&dir.dir, &dir.path, name.as_ref()) {
            return Err(refused(Refusal::HostFile));
        }
        if matches!(kind(&dir.dir, &name), Ok(Entry::Link)) {
            return Err(refused(Refusal::LinkOutside));
        }
        let file = match open_file(&dir.dir, &name).map_err(|e| unopened(&dir.dir, &name, e)) {
            Ok(file) => file,
            Err(Reach::Missing | Reach::NotDir) => return Ok(Value::Nothing),
            Err(Reach::Refused(refusal)) => return Err(refused(refusal)),
            Err(Reach::Failed(e)) => return Err(failed(&io_reason(&e))),
        };
        // Checked on the handle: what was opened is what is read, whatever the name points at now.
        let meta = file.metadata().map_err(|e| failed(&io_reason(&e)))?;
        if self.host_files.contains_file(&meta) {
            return Err(refused(Refusal::HostFile));
        }
        if !meta.is_file() {
            return Err(not_regular(target));
        }
        let max = self.limit("read_max_bytes");
        let mut bytes = Vec::new();
        accessed.set(true);
        file.into_std()
            .take(max.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| failed(&io_reason(&e)))?;
        if bytes.len() as u64 > max {
            return Err(self::failed(
                "read",
                target,
                &format!("it's bigger than `read_max_bytes` ({})", size(max)),
                crate::config::effect_limit_help("read_max_bytes"),
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| failed("it isn't UTF-8 text"))?;
        Ok(Value::text(&text))
    }

    /// `list_files(dir)` (`language/14` §6, `runtime/30` R-RUN-32): the regular files directly in `dir` as paths in the
    /// grant's form, in byte order, a link among them listed only if it may be followed to a regular file inside a
    /// `read` grant, and a name `read_text` would refuse left out. The names scanned count toward `read_max_bytes`
    /// (`VL0608` past it, whatever the order they come in); more than `max_list_size` listed is `VL0606`, and no name
    /// past the first `max_list_size` + 1 is kept or looked at. A missing or non-directory `dir` is `VL0608`.
    pub(crate) fn list_files(&self, path: &str, accessed: &Cell<bool>) -> Result<Value, Failure> {
        let checked = self
            .check(Capability::Read, path)
            .map_err(|refusal| out_of_scope("list", path, Capability::Read, refusal))?;
        let target = checked.text.as_str();
        if self.host_files.contains(&self.root.join(target)) {
            return Err(out_of_scope("list", target, Capability::Read, Refusal::HostFile));
        }
        let failed = |reason: &str| failed("list", target, reason, None);
        let base = self.open_grant(Capability::Read, checked.grant, false, None, None);
        let dir = match base.and_then(|base| self.walk(Capability::Read, base, &checked.below, false, None, None)) {
            Ok(dir) => dir,
            Err(Reach::Missing) => return Err(failed("it doesn't exist")),
            Err(Reach::NotDir) => return Err(failed("it isn't a directory")),
            Err(Reach::Refused(refusal)) => return Err(out_of_scope("list", target, Capability::Read, refusal)),
            Err(Reach::Failed(e)) => return Err(failed(&io_reason(&e))),
        };
        self.list_directory(target, dir, accessed)
    }

    fn list_directory(&self, target: &str, dir: Open, accessed: &Cell<bool>) -> Result<Value, Failure> {
        let failed = |reason: &str| failed("list", target, reason, None);
        if self.host_files.contains(&dir.path)
            || dir
                .dir
                .dir_metadata()
                .is_ok_and(|meta| self.host_files.contains_file(&meta))
        {
            return Err(out_of_scope("list", target, Capability::Read, Refusal::HostFile));
        }
        let prefix = target.trim_end_matches('/');
        let max_bytes = self.limit("read_max_bytes");
        let mut scanned: u64 = 0;
        let mut names = Vec::new();
        accessed.set(true);
        for entry in dir.dir.entries().map_err(|e| failed(&io_reason(&e)))? {
            let entry = entry.map_err(|e| failed(&io_reason(&e)))?;
            let name = entry.file_name();
            scanned = scanned.saturating_add(name.len() as u64);
            if scanned > max_bytes {
                return Err(self::failed(
                    "list",
                    target,
                    &format!(
                        "its file names together are bigger than `read_max_bytes` ({})",
                        size(max_bytes)
                    ),
                    crate::config::effect_limit_help("read_max_bytes"),
                ));
            }
            let Some(name) = name.to_str() else {
                return Err(failed("a file name in it isn't UTF-8"));
            };
            if names.len() as u64 > MAX_LIST_SIZE || self.check(Capability::Read, &format!("{prefix}/{name}")).is_err()
            {
                continue;
            }
            if self.host_files.contains_at(&dir.dir, &dir.path, name.as_ref()) {
                continue;
            }
            let listed = match kind(&dir.dir, name).map_err(|e| failed(&io_reason(&e)))? {
                Entry::File => true,
                Entry::Link => self
                    .resolve_file(Capability::Read, &dir.path.join(name), None)
                    .is_ok_and(|(dir, name)| matches!(kind(&dir.dir, &name), Ok(Entry::File))),
                Entry::Dir | Entry::Other | Entry::Missing => false,
            };
            if listed {
                names.push(name.to_owned());
            }
        }
        let length = names.len() as u64;
        if length > MAX_LIST_SIZE {
            return Err(velme_builtins::Error::ListTooLong { length: length.into() }.into());
        }
        names.sort_unstable();
        Ok(Value::list(
            names
                .iter()
                .map(|name| Value::text(&format!("{prefix}/{name}")))
                .collect(),
        ))
    }

    /// Writes the staged `files` (path in the grant's form, text), already without duplicates of spelling, in staging
    /// order and two phases (`runtime/30` R-RUN-34): every file is checked again and written to a temporary file in its
    /// directory, reached by handle, missing directories made; then all are renamed into place. Two paths that reach one
    /// file (an absolute spelling, a followed link) are written once if their texts are equal and are a conflict if not
    /// (RR3). A failure before the renames removes every temporary file and every directory made, so nothing is
    /// written; a rename failing part-way removes the remaining temporary files and the directories made that are still
    /// empty. Returns the paths saved.
    pub(crate) fn commit(&self, files: &[(String, Arc<str>)]) -> Result<Vec<String>, CommitError> {
        self.commit_inner(files, None)
    }

    pub(crate) fn commit_for_send(
        &self,
        files: &[(String, Arc<str>)],
        stopped: &velme_builtins::effect::StopCheck<'_>,
    ) -> (PublicationState, Result<Vec<String>, CommitError>) {
        if stopped() {
            return (PublicationState::NotStarted, Err(CommitError::Stopped));
        }
        let result = self.commit_inner(files, Some(stopped));
        let state = match &result {
            Ok(_) | Err(CommitError::Cleanup { .. }) => PublicationState::Committed,
            Err(CommitError::Rollback { .. }) => PublicationState::Incomplete,
            Err(_) => PublicationState::RolledBack,
        };
        (state, result)
    }

    fn commit_inner(
        &self,
        files: &[(String, Arc<str>)],
        stopped: Option<&velme_builtins::effect::StopCheck<'_>>,
    ) -> Result<Vec<String>, CommitError> {
        let guard = self.guard();
        let mut created: Vec<CreatedDir> = Vec::new();
        let mut pending: Vec<Staged> = Vec::new();
        let mut reached: std::collections::HashMap<(Identity, String), usize> = std::collections::HashMap::new();
        for (path, text) in files {
            if stopped.is_some_and(|stopped| stopped()) {
                return Err(abandon(pending, created, CommitError::Stopped, stopped.is_some()));
            }
            let staged = match self.stage_on_disk(path, text, &mut created, &guard) {
                Ok(staged) => staged,
                Err(error) => {
                    return Err(abandon(pending, created, error, stopped.is_some()));
                }
            };
            let first = reached.get(&staged.key).and_then(|i| pending.get(*i));
            match first {
                None => {
                    reached.insert(staged.key.clone(), pending.len());
                    pending.push(staged);
                }
                Some(first) if first.text == staged.text => {
                    if stopped.is_some_and(|stopped| stopped()) {
                        pending.push(staged);
                        return Err(abandon(pending, created, CommitError::Stopped, true));
                    }
                    let result = staged.dir.dir.remove_file(&staged.temp);
                    if let Some(stopped) = stopped
                        && let Err(error) = result
                    {
                        let cause = if stopped() {
                            CommitError::Stopped
                        } else {
                            CommitError::Failed {
                                path: staged.path.clone(),
                                reason: io_reason(&error),
                                saved: Vec::new(),
                            }
                        };
                        pending.push(staged);
                        return Err(abandon(pending, created, cause, true));
                    }
                }
                Some(first) => {
                    let conflict = CommitError::Conflict {
                        first: first.path.clone(),
                        path: staged.path.clone(),
                    };
                    pending.push(staged);
                    return Err(abandon(pending, created, conflict, stopped.is_some()));
                }
            }
        }
        self.publish_with_stop(pending, created, |staged| self.protected_destination(staged), stopped)
    }

    fn protected_destination(&self, staged: &Staged) -> bool {
        self.host_files
            .contains_at(&staged.dir.dir, &staged.dir.path, staged.name.as_ref())
    }

    #[cfg(test)]
    fn publish(
        &self,
        pending: Vec<Staged>,
        created: Vec<CreatedDir>,
        protected: impl FnMut(&Staged) -> bool,
    ) -> Result<Vec<String>, CommitError> {
        self.publish_with_stop(pending, created, protected, None)
    }

    fn publish_with_stop(
        &self,
        pending: Vec<Staged>,
        created: Vec<CreatedDir>,
        mut protected: impl FnMut(&Staged) -> bool,
        stopped: Option<&velme_builtins::effect::StopCheck<'_>>,
    ) -> Result<Vec<String>, CommitError> {
        let mut files: Vec<_> = pending
            .into_iter()
            .map(|staged| Publication {
                staged,
                original: None,
                output: None,
                renamed: false,
            })
            .collect();
        let result = match self.publish_all(&mut files, &mut protected, stopped) {
            Err(_) if stopped.is_some_and(|stopped| stopped()) => Err((String::new(), PublishError::Stopped)),
            result => result,
        };
        let keep_published = result.is_ok()
            || stopped.is_none() && !matches!(result, Err((_, PublishError::Protected | PublishError::Stopped)));
        let cleanup_started = std::time::Instant::now();
        let can_clean = || stopped.is_none() || cleanup_started.elapsed() < std::time::Duration::from_secs(5);
        let mut saved = Vec::new();
        let mut unrestored = Vec::new();
        for file in files.into_iter().rev() {
            let staged = &file.staged;
            if file.renamed && keep_published {
                if let Some(original) = &file.original {
                    let removed = can_clean() && self.discard_original(staged, original).is_ok();
                    if stopped.is_some() && !removed {
                        unrestored.push(Unrestored {
                            path: staged.path.clone(),
                            set_aside: Some(staged.dir.path.join(&original.temp)),
                        });
                    }
                }
                saved.push(file.staged.path);
            } else {
                if (file.renamed || file.original.is_some())
                    && (!can_clean() || self.restore(&file, stopped.is_some()).is_err())
                {
                    unrestored.push(Unrestored {
                        path: staged.path.clone(),
                        set_aside: file
                            .original
                            .as_ref()
                            .map(|original| staged.dir.path.join(&original.temp)),
                    });
                }
                if !file.renamed {
                    let removed = can_clean() && scratch_removed(staged);
                    if stopped.is_some() && !removed {
                        unrestored.push(Unrestored {
                            path: staged.dir.path.join(&staged.temp).to_string_lossy().into_owned(),
                            set_aside: None,
                        });
                    }
                }
            }
        }
        saved.reverse();
        unrestored.reverse();
        let cause = match result {
            Ok(()) if !unrestored.is_empty() => {
                return Err(CommitError::Cleanup {
                    saved,
                    remaining: unrestored,
                });
            }
            Ok(()) => return Ok(saved),
            Err((_, PublishError::Stopped)) => CommitError::Stopped,
            Err((path, PublishError::Protected)) => CommitError::HostFile { path, saved },
            Err((path, PublishError::Io(error))) => CommitError::Failed {
                path,
                reason: io_reason(&error),
                saved,
            },
        };
        remove_created(created, &can_clean, stopped.is_some(), keep_published, &mut unrestored);
        if unrestored.is_empty() {
            Err(cause)
        } else {
            Err(CommitError::Rollback {
                cause: Box::new(cause),
                unrestored,
            })
        }
    }

    fn publish_all(
        &self,
        files: &mut [Publication],
        protected: &mut impl FnMut(&Staged) -> bool,
        stopped: Option<&velme_builtins::effect::StopCheck<'_>>,
    ) -> Result<(), (String, PublishError)> {
        let check = || {
            if stopped.is_some_and(|stopped| stopped()) {
                return Err((String::new(), PublishError::Stopped));
            }
            Ok(())
        };
        check()?;
        if let Some(file) = files.iter().find(|file| protected(&file.staged)) {
            return Err((file.staged.path.clone(), PublishError::Protected));
        }
        let prepare_rollback = stopped.is_some() || !self.host_files.is_empty();
        if prepare_rollback {
            for file in &mut *files {
                self.set_aside(file, stopped)
                    .map_err(|error| (file.staged.path.clone(), error))?;
            }
        }
        for file in files {
            self.publish_one(file, prepare_rollback, protected, stopped)
                .map_err(|error| (file.staged.path.clone(), error))?;
        }
        check()
    }

    fn set_aside(
        &self,
        file: &mut Publication,
        stopped: Option<&velme_builtins::effect::StopCheck<'_>>,
    ) -> Result<(), PublishError> {
        let staged = &file.staged;
        if self.protected_destination(staged) {
            return Err(PublishError::Protected);
        }
        let dir = &staged.dir.dir;
        let original = match open_file(dir, &staged.name) {
            Ok(original) => original,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let meta = original.metadata()?;
        if self.host_files.contains_file(&meta) {
            return Err(PublishError::Protected);
        }
        if !meta.is_file() {
            return Err(std::io::Error::other("it isn't a regular file").into());
        }
        let id = (meta.dev(), meta.ino());
        let (temp, linked) = rename_aside(dir, &staged.name, id, stopped)?;
        let protected = self.host_files.contains_at(dir, &staged.dir.path, temp.as_ref());
        let found = regular_identity(dir, &temp);
        file.original = Some(SetAside {
            temp,
            file: original,
            id,
            linked,
        });
        if protected {
            return Err(PublishError::Protected);
        }
        if found? != Some(id) {
            return Err(destination_changed().into());
        }
        Ok(())
    }

    fn publish_one(
        &self,
        file: &mut Publication,
        prepare_rollback: bool,
        protected: &mut impl FnMut(&Staged) -> bool,
        stopped: Option<&velme_builtins::effect::StopCheck<'_>>,
    ) -> Result<(), PublishError> {
        let staged = &file.staged;
        if protected(staged) {
            return Err(PublishError::Protected);
        }
        let dir = &staged.dir.dir;
        if !prepare_rollback {
            replace(dir, &staged.temp, &staged.name, staged.after.as_ref())?;
            file.renamed = true;
            return Ok(());
        }
        let linked = file.original.as_ref().filter(|original| original.linked);
        if regular_identity(dir, &staged.name)? != linked.map(|original| original.id) {
            return Err(destination_changed().into());
        }
        let output =
            regular_identity(dir, &staged.temp)?.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        let readonly = if let Some(original) = linked
            && !cfg!(unix)
        {
            let permissions = original.file.metadata()?.permissions();
            permissions.readonly().then_some(permissions)
        } else {
            None
        };
        if self.protected_destination(staged) {
            return Err(PublishError::Protected);
        }
        check_stopped(stopped)?;
        with_writable(dir, &staged.name, readonly.as_ref(), || {
            if readonly.is_some() && stopped.is_some_and(|stopped| stopped()) {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            dir.rename(&staged.temp, dir, &staged.name)
        })?;
        file.renamed = true;
        file.output = Some(output);
        if let (Some(original), Some(permissions)) = (linked, readonly) {
            if self
                .host_files
                .contains_at(dir, &staged.dir.path, original.temp.as_ref())
            {
                return Err(PublishError::Protected);
            }
            check_original(dir, &original.temp, original.id)?;
            // Restore permissions changed for the rename even if the watchdog has since stopped it.
            dir.set_symlink_permissions(&original.temp, permissions)?;
        }
        if let Some(permissions) = &staged.after {
            check_stopped(stopped)?;
            dir.set_symlink_permissions(&staged.name, permissions.clone())?;
        }
        Ok(())
    }

    fn restore(&self, file: &Publication, require_cleanup: bool) -> std::io::Result<()> {
        let staged = &file.staged;
        let dir = &staged.dir.dir;
        if self.protected_destination(staged) {
            return Err(destination_changed());
        }
        let current = regular_identity(dir, &staged.name)?;
        if let Some(original) = &file.original {
            if current == Some(original.id) {
                let cleanup = self.discard_original(staged, original);
                return if require_cleanup { cleanup } else { Ok(()) };
            }
            if regular_identity(dir, &original.temp)? != Some(original.id)
                || self
                    .host_files
                    .contains_at(dir, &staged.dir.path, original.temp.as_ref())
            {
                return Err(destination_changed());
            }
        }
        if current.is_some() && current != file.output {
            return Err(destination_changed());
        }
        let readonly = current.and(staged.after.as_ref());
        match &file.original {
            Some(original) => with_writable(dir, &staged.name, readonly, || {
                dir.rename(&original.temp, dir, &staged.name)
            }),
            None if current.is_some() => with_writable(dir, &staged.name, readonly, || dir.remove_file(&staged.name)),
            None => Ok(()),
        }
    }

    fn discard_original(&self, staged: &Staged, original: &SetAside) -> std::io::Result<()> {
        let dir = &staged.dir.dir;
        if regular_identity(dir, &original.temp).ok() != Some(Some(original.id))
            || self
                .host_files
                .contains_at(dir, &staged.dir.path, original.temp.as_ref())
        {
            return Err(destination_changed());
        }
        if !cfg!(unix)
            && let Ok(meta) = original.file.metadata()
        {
            let permissions = meta.permissions();
            if permissions.readonly() {
                let removed = with_writable(dir, &original.temp, Some(&permissions), || {
                    dir.remove_file(&original.temp)
                });
                if removed.is_ok() && meta.nlink() > 1 {
                    let _ = original.file.set_permissions(permissions);
                }
                return removed;
            }
        }
        dir.remove_file(&original.temp)
    }

    /// The identities of the project's `velme.toml`, `velme.lock` and `.velme/`, those that exist.
    fn guard(&self) -> Guard {
        let mut guard = Guard::default();
        let Ok(root) = Dir::open_ambient_dir(&self.root, cap_std::ambient_authority()) else {
            return guard;
        };
        for name in ["velme.toml", "velme.lock"] {
            if let Ok(Some(id)) = file_identity(&root, name) {
                guard.files.push(id);
            }
        }
        if matches!(kind(&root, ".velme"), Ok(Entry::Dir)) {
            guard.velme_dir = root
                .open_dir_nofollow(".velme")
                .and_then(|dir| dir.dir_metadata())
                .ok()
                .map(|m| (m.dev(), m.ino()));
        }
        guard
    }

    /// The first phase of a commit for one file: checked again, its directory reached by handle (missing ones made and
    /// listed in `created`), the name it will replace compared with the project's own files by identity, and its text
    /// written to a temporary file there with the permissions of the file it replaces. Returns that directory, the
    /// temporary name and the final name.
    fn stage_on_disk(
        &self,
        path: &str,
        text: &str,
        created: &mut Vec<CreatedDir>,
        guard: &Guard,
    ) -> Result<Staged, CommitError> {
        let refused = |refusal| CommitError::OutOfScope(path.to_owned(), refusal);
        let failed = |reason: String| CommitError::Failed {
            path: path.to_owned(),
            reason,
            saved: Vec::new(),
        };
        let from_reach = |reach: Reach| match reach {
            Reach::Missing => failed("its granted directory doesn't exist".into()),
            Reach::NotDir => failed("a part of its path isn't a directory".into()),
            Reach::Refused(refusal) => refused(refusal),
            Reach::Failed(e) => failed(io_reason(&e)),
        };
        let checked = self.check(Capability::Write, path).map_err(refused)?;
        if self.host_files.contains(&self.root.join(&checked.text)) {
            return Err(refused(Refusal::HostFile));
        }
        let (last, dirs) = checked.below.split_last().ok_or(refused(Refusal::Outside))?;
        let base = self
            .open_grant(Capability::Write, checked.grant, false, Some(created), Some(guard))
            .map_err(from_reach)?;
        let dir = self
            .walk(Capability::Write, base, dirs, false, Some(created), Some(guard))
            .map_err(from_reach)?;
        let (dir, name) = match kind(&dir.dir, last).map_err(|e| failed(io_reason(&e)))? {
            Entry::Missing | Entry::File => (dir, last.clone()),
            Entry::Link => self
                .follow_file(Capability::Write, &dir, last, Some(guard))
                .map_err(from_reach)?,
            Entry::Dir | Entry::Other => return Err(failed("it isn't a regular file".into())),
        };
        if self.host_files.contains_at(&dir.dir, &dir.path, name.as_ref()) {
            return Err(refused(Refusal::HostFile));
        }
        let permissions = match kind(&dir.dir, &name).map_err(|e| failed(io_reason(&e)))? {
            Entry::Missing => None,
            Entry::File => {
                let file = open_file(&dir.dir, &name)
                    .map_err(|e| unopened(&dir.dir, &name, e))
                    .map_err(from_reach)?;
                let meta = file.metadata().map_err(|e| failed(io_reason(&e)))?;
                if self.host_files.contains_file(&meta) {
                    return Err(refused(Refusal::HostFile));
                }
                let id = (meta.dev(), meta.ino());
                if guard.files.contains(&id) || protected_sibling(&dir.dir, id) {
                    return Err(refused(Refusal::Protected));
                }
                Some(kept_permissions(meta.permissions()))
            }
            Entry::Link => return Err(refused(Refusal::LinkOutside)),
            Entry::Dir | Entry::Other => return Err(failed("it isn't a regular file".into())),
        };
        // Unix gives the temporary file the replaced file's mode before the rename. Elsewhere the only bit is
        // read-only, which would make the rename over the replaced file fail, so it is set after the rename (RR5).
        let (now, after) = match permissions {
            Some(permissions) if !cfg!(unix) => (None, permissions.readonly().then_some(permissions)),
            permissions => (permissions, None),
        };
        // Identity before the temporary file, so a failure here leaves no untracked temp behind (P4 gate simplify).
        let identity = dir
            .dir
            .dir_metadata()
            .map(|m| (m.dev(), m.ino()))
            .map_err(|e| failed(io_reason(&e)))?;
        let temp = write_temp(&dir.dir, text.as_bytes(), now).map_err(|e| failed(io_reason(&e)))?;
        Ok(Staged {
            dir,
            temp,
            key: (identity, fold(&name)),
            name,
            path: path.to_owned(),
            text: Arc::from(text),
            after,
        })
    }
}

struct CreatedDir {
    parent: Dir,
    name: String,
    path: PathBuf,
    id: Identity,
}

/// Closes open handles before removing the directories created by staging.
fn abandon(pending: Vec<Staged>, created: Vec<CreatedDir>, cause: CommitError, sending: bool) -> CommitError {
    let started = std::time::Instant::now();
    let can_clean = || !sending || started.elapsed() < std::time::Duration::from_secs(5);
    let mut unrestored = Vec::new();
    for staged in pending {
        let removed = can_clean() && scratch_removed(&staged);
        if sending && !removed {
            unrestored.push(Unrestored {
                path: staged.dir.path.join(&staged.temp).to_string_lossy().into_owned(),
                set_aside: None,
            });
        }
    }
    remove_created(created, &can_clean, sending, false, &mut unrestored);
    if unrestored.is_empty() {
        cause
    } else {
        CommitError::Rollback {
            cause: Box::new(cause),
            unrestored,
        }
    }
}

fn scratch_removed(staged: &Staged) -> bool {
    match staged.dir.dir.remove_file(&staged.temp) {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn remove_created(
    created: Vec<CreatedDir>,
    can_clean: &impl Fn() -> bool,
    sending: bool,
    keep_published: bool,
    unrestored: &mut Vec<Unrestored>,
) {
    for dir in created.into_iter().rev() {
        let removed = can_clean()
            && match dir.parent.symlink_metadata(&dir.name) {
                Ok(meta) if meta.is_dir() && (meta.dev(), meta.ino()) == dir.id => {
                    match dir.parent.remove_dir(&dir.name) {
                        Ok(()) => true,
                        Err(error) => {
                            error.kind() == std::io::ErrorKind::NotFound
                                || (keep_published && error.kind() == std::io::ErrorKind::DirectoryNotEmpty)
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                _ => false,
            };
        if sending && !removed {
            unrestored.push(Unrestored {
                path: dir.path.to_string_lossy().into_owned(),
                set_aside: None,
            });
        }
    }
}

/// Renames `staged` into place. A replaced read-only file off Unix is made writable just before, and the new file
/// read-only just after (RR5).
fn replace(dir: &Dir, temp: &str, name: &str, after: Option<&Permissions>) -> std::io::Result<()> {
    if let Some(permissions) = after {
        let mut writable = permissions.clone();
        writable.set_readonly(false);
        dir.set_permissions(name, writable)?;
    }
    dir.rename(temp, dir, name)?;
    match after {
        Some(permissions) => dir.set_permissions(name, permissions.clone()),
        None => Ok(()),
    }
}

/// Windows requires a writable target for removal or replacement, including when undoing a publish (D-273).
fn with_writable(
    dir: &Dir,
    name: &str,
    readonly: Option<&Permissions>,
    operation: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    if let Some(permissions) = readonly {
        let mut writable = permissions.clone();
        writable.set_readonly(false);
        dir.set_symlink_permissions(name, writable)?;
    }
    let result = operation();
    if let (Err(_), Some(permissions)) = (&result, readonly) {
        let _ = dir.set_symlink_permissions(name, permissions.clone());
    }
    result
}

fn destination_changed() -> std::io::Error {
    std::io::Error::other("the destination changed while files were being saved")
}

/// An absent entry or the identity of a regular file, refusing a concurrently installed link or directory.
fn regular_identity(dir: &Dir, name: &str) -> std::io::Result<Option<Identity>> {
    let meta = match dir.symlink_metadata(name) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.is_file() {
        return Err(destination_changed());
    }
    #[cfg(not(unix))]
    let meta = {
        let meta = open_file(dir, name)?.metadata()?;
        if !meta.is_file() {
            return Err(destination_changed());
        }
        meta
    };
    Ok(Some((meta.dev(), meta.ino())))
}

fn check_original(dir: &Dir, name: &str, id: Identity) -> std::io::Result<()> {
    if regular_identity(dir, name)? == Some(id) {
        Ok(())
    } else {
        Err(destination_changed())
    }
}

fn check_stopped(stopped: Option<&velme_builtins::effect::StopCheck<'_>>) -> Result<(), PublishError> {
    if stopped.is_some_and(|stopped| stopped()) {
        return Err(PublishError::Stopped);
    }
    Ok(())
}

/// Set aside the existing directory entry without reading its contents (D-273).
fn rename_aside(
    dir: &Dir,
    name: &str,
    id: Identity,
    stopped: Option<&velme_builtins::effect::StopCheck<'_>>,
) -> Result<(String, bool), PublishError> {
    check_stopped(stopped)?;
    let (temp, placeholder) = new_temp(dir, true)?;
    drop(placeholder);
    let moved = (|| {
        check_original(dir, name, id)?;
        check_stopped(stopped)?;
        dir.rename(name, dir, &temp).map_err(Into::into)
    })();
    match moved {
        Ok(()) => Ok((temp, false)),
        Err(error) => {
            let _ = dir.remove_file(&temp);
            if let PublishError::Io(ref source) = error
                && matches!(
                    source.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported
                )
            {
                let link = temp_name();
                check_original(dir, name, id)?;
                check_stopped(stopped)?;
                dir.hard_link(name, dir, &link)?;
                return Ok((link, true));
            }
            Err(error)
        }
    }
}

/// What the entry `name` of `dir` is, without following a link.
fn kind(dir: &Dir, name: &str) -> std::io::Result<Entry> {
    match dir.symlink_metadata(name) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(Entry::Link),
        Ok(meta) if meta.is_dir() => Ok(Entry::Dir),
        Ok(meta) if meta.is_file() => Ok(Entry::File),
        Ok(_) => Ok(Entry::Other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Entry::Missing),
        Err(e) => Err(e),
    }
}

/// The directory `name` in `open`, never through a link.
fn child(open: &Open, name: &str) -> Result<Open, Reach> {
    Ok(Open {
        dir: open
            .dir
            .open_dir_nofollow(name)
            .map_err(|e| unopened(&open.dir, name, e))?,
        path: open.path.join(name),
    })
}

/// Why `name` in `dir` couldn't be opened without following a link: if it is a link now, one swapped in since its kind
/// was read, that is a refusal (`VL0803`), not a failure (RR7).
fn unopened(dir: &Dir, name: &str, error: std::io::Error) -> Reach {
    match kind(dir, name) {
        Ok(Entry::Link) => Reach::Refused(Refusal::LinkOutside),
        _ if error.kind() == std::io::ErrorKind::NotFound => Reach::Missing,
        _ => Reach::Failed(error),
    }
}

/// The file `name` in `dir` for reading, never through a link and never blocking on a FIFO.
pub(super) fn open_file(dir: &Dir, name: impl AsRef<Path>) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    dir.open_with(name, &options)
}

/// The identity of the regular file `name` in `dir`, if there is one.
fn file_identity(dir: &Dir, name: &str) -> std::io::Result<Option<Identity>> {
    if kind(dir, name)? != Entry::File {
        return Ok(None);
    }
    let meta = open_file(dir, name)?.metadata()?;
    Ok(Some((meta.dev(), meta.ino())))
}

/// Whether the file of identity `id` in `dir` is also there under a protected name: on Windows, a file has an 8.3 short
/// name besides its long one (`MAIN~1.VEL` for `main.velme`), which only its identity shows (D-201). Elsewhere a name
/// has one spelling per entry, which the text check already covers.
fn protected_sibling(dir: &Dir, id: Identity) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let Ok(entries) = dir.entries() else {
        return true;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let name = entry.file_name();
        name.to_str()
            .is_some_and(|name| protected(&[name]) && file_identity(dir, name).ok().flatten() == Some(id))
    })
}

/// The permissions a replacing file takes from the one it replaces: its permission bits, without setuid, setgid or the
/// sticky bit (R-RUN-34, D-201).
fn kept_permissions(permissions: Permissions) -> Permissions {
    #[cfg(unix)]
    {
        use cap_std::fs::PermissionsExt as _;
        Permissions::from_mode(permissions.mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        permissions
    }
}

fn temp_name() -> String {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(".velme-{:08x}{n:016x}.tmp", std::process::id())
}

fn new_temp(dir: &Dir, _owner_only: bool) -> std::io::Result<(String, File)> {
    let temp = temp_name();
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt as _;
        options.mode(if _owner_only { 0o600 } else { 0o666 });
    }
    let file = dir.open_with(&temp, &options)?;
    Ok((temp, file))
}

/// Writes `bytes` to a new temporary file in `dir`, never through a link, and returns its name: a fixed-length name, so
/// a valid final name never makes it too long. A file that replaces another is created owner-only and then given
/// `permissions`; a new file gets the default mode less the umask.
fn write_temp(dir: &Dir, bytes: &[u8], permissions: Option<Permissions>) -> std::io::Result<String> {
    let (temp, mut file) = new_temp(dir, permissions.is_some())?;
    let written = file
        .write_all(bytes)
        .and_then(|()| match permissions {
            Some(permissions) => file.set_permissions(permissions),
            None => Ok(()),
        })
        .and_then(|()| file.sync_all());
    if let Err(e) = written {
        drop(file);
        let _ = dir.remove_file(&temp);
        return Err(e);
    }
    Ok(temp)
}

/// `VL0803` for `action` on `target`, refused for `refusal`.
pub(crate) fn out_of_scope(action: &str, target: &str, capability: Capability, refusal: Refusal) -> Failure {
    let (reason, help) = refusal.words(capability);
    Error::out_of_scope(action, target, &reason, help).into()
}

/// `VL0608` for `action` on `target`.
fn failed(action: &str, target: &str, reason: &str, help: Option<String>) -> Failure {
    Error::effect_failed(action, target, reason, help).into()
}

/// `VL0608` for a read of something that isn't a regular file (R-RUN-32).
fn not_regular(target: &str) -> Failure {
    failed(
        "read",
        target,
        "it isn't a regular file (only regular files are read, never a FIFO, device, socket or directory)",
        None,
    )
}

/// The reason an I/O error gives, in words that are the same on every OS.
pub(crate) fn io_reason(error: &std::io::Error) -> String {
    error.kind().to_string()
}

/// `bytes` in the units `[effects.limits]` takes.
fn size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    const KIB: u64 = 1 << 10;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB && bytes.is_multiple_of(KIB) {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use velme_builtins::Value;
    use velme_builtins::execution::Failure;
    use velme_diagnostics::Span;

    use super::{Capability, CommitError, Grants, PublicationState, Refusal, fold, protected};
    use crate::config::EffectConfig;

    fn project(test: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/scope")
            .join(test);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("project directory");
        dir
    }

    fn config(read: &[&str], write: &[&str], follow: bool) -> EffectConfig {
        let mut config = EffectConfig {
            read: read.iter().map(|g| (*g).to_owned()).collect(),
            write: write.iter().map(|g| (*g).to_owned()).collect(),
            ..EffectConfig::default()
        };
        for key in ["read_follow_symlinks", "write_follow_symlinks"] {
            config.options.insert(key.into(), follow.into());
        }
        config
    }

    fn grants(dir: &Path) -> Grants {
        Grants::new(config(&["data"], &["out"], false), dir.to_path_buf())
    }

    fn protected_writes(test: &str) -> (PathBuf, Grants) {
        let dir = project(test);
        std::fs::write(dir.join(crate::SECRETS_FILE), "keep secret").expect("secret store");
        std::fs::create_dir(dir.join("out")).expect("out");
        let grants = grants(&dir).with_host_files(Arc::new(crate::HostFiles::beside_config(Some(
            &dir.join("config.toml"),
        ))));
        (dir, grants)
    }

    fn staged(paths: &[&str]) -> Vec<(String, Arc<str>)> {
        paths
            .iter()
            .map(|path| ((*path).to_owned(), Arc::from("new")))
            .collect()
    }

    /// The code and message of `failure`.
    fn said(failure: Failure) -> (String, String) {
        let diagnostic = failure.diagnostic("G", Span::default());
        (diagnostic.code.as_str().to_owned(), diagnostic.message)
    }

    #[cfg(unix)]
    #[test]
    fn p6s_gate_c2_goal_access_refuses_a_link_in_a_relocated_parent() {
        let root = project("relocated-parent").canonicalize().expect("root");
        let path = root.join("data");
        let relocated = root.join("relocated");
        let store = root.join(crate::APPROVALS_FILE);
        let grants = Grants::new(config(&["data"], &["data"], true), root.clone()).with_host_files(Arc::new(
            crate::HostFiles::beside_config(Some(&root.join("config.toml"))),
        ));
        std::fs::write(&store, "private").expect("store");
        std::fs::create_dir(&path).expect("data");
        let pin = || {
            grants
                .open_grant(Capability::Read, 0, false, None, None)
                .expect("pinned directory")
        };
        let reads = pin();
        let writes = pin();
        let listing = pin();
        std::fs::rename(&path, &relocated).expect("relocate");
        std::fs::create_dir(&path).expect("replacement data");
        std::fs::write(path.join("entry"), "decoy").expect("decoy");
        std::os::unix::fs::symlink(&store, relocated.join("entry")).expect("store symlink");

        let accessed = Cell::new(false);
        let (code, message) = said(
            grants
                .read_file("data/entry", reads, "entry", &accessed)
                .expect_err("refused read"),
        );
        assert_eq!(code, "VL0803");
        assert!(message.contains("protected user store"), "{message}");
        assert!(!accessed.get(), "the link was refused before data access");
        assert_eq!(
            grants.list_directory("data", listing, &accessed).expect("listing"),
            Value::list(vec![])
        );
        assert!(matches!(
            grants.follow_file(Capability::Write, &writes, "entry", Some(&grants.guard())),
            Err(super::Reach::Refused(Refusal::HostFile))
        ));
        assert_eq!(std::fs::read_to_string(&store).expect("store"), "private");
    }

    /// Every name under `dir`, recursively, without following links.
    fn listing(dir: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(next) = pending.pop() {
            for entry in std::fs::read_dir(&next).expect("directory").filter_map(Result::ok) {
                let path = entry.path();
                // `/` on every platform, so the expected listings read the same on Windows.
                found.push(
                    path.strip_prefix(dir)
                        .expect("inside")
                        .display()
                        .to_string()
                        .replace('\\', "/"),
                );
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    pending.push(path);
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn d271_goal_commit_refuses_a_store_hardlink_introduced_after_staging() {
        let dir = project("d271_commit");
        let store = dir.join(crate::APPROVALS_FILE);
        std::fs::write(&store, "keep").expect("approval store");
        let grants = Grants::new(
            EffectConfig {
                write: vec!["out".into()],
                ..EffectConfig::default()
            },
            dir.clone(),
        )
        .with_host_files(Arc::new(crate::HostFiles::beside_config(Some(
            &dir.join("config.toml"),
        ))));
        std::fs::create_dir(dir.join("out")).expect("out");
        let mut created = Vec::new();
        let staged = grants
            .stage_on_disk("out/output", "replace", &mut created, &grants.guard())
            .expect("staged");
        let destination = dir.join("out/output");
        std::fs::hard_link(&store, &destination).expect("alias");
        assert!(
            matches!(grants.publish(vec![staged], created, |file| grants.protected_destination(file)), Err(CommitError::HostFile { saved, .. }) if saved.is_empty())
        );
        assert_eq!(std::fs::read_to_string(destination).expect("store kept"), "keep");
        assert_eq!(std::fs::read_dir(dir.join("out")).expect("out").count(), 1);
    }

    #[test]
    fn p6s_gate_b_early_or_late_store_refusal_rolls_back_preceding_outputs() {
        for late in [false, true] {
            for existing in [false, true] {
                let dir = project("commit_floor_rollback");
                let store = dir.join(crate::SECRETS_FILE);
                std::fs::write(&store, "keep secret").expect("secret store");
                std::fs::create_dir(dir.join("out")).expect("out");
                let first = dir.join("out/first");
                let second = dir.join("out/second");
                if existing {
                    std::fs::write(&first, "original").expect("first output");
                }
                let grants = Grants::new(
                    EffectConfig {
                        write: vec!["out".into()],
                        ..EffectConfig::default()
                    },
                    dir.clone(),
                )
                .with_host_files(Arc::new(crate::HostFiles::beside_config(Some(
                    &dir.join("config.toml"),
                ))));
                let mut created = Vec::new();
                let staged = ["out/first", "out/second"].map(|path| {
                    grants
                        .stage_on_disk(path, "replacement", &mut created, &grants.guard())
                        .expect("staged")
                });
                if !late {
                    std::fs::hard_link(&store, &second).expect("after staging");
                }
                let error = grants
                    .publish(staged.into(), created, |entry| {
                        if late
                            && entry.path == "out/second"
                            && std::fs::read_to_string(&first).as_deref().ok() == Some("replacement")
                        {
                            std::fs::hard_link(&store, &second).expect("after first rename");
                        }
                        grants.protected_destination(entry)
                    })
                    .expect_err("protected destination");
                let (diagnostic, saved) = crate::sched::commit_failure("Effects", Default::default(), error);
                assert_eq!(diagnostic.code.as_str(), "VL0803");
                assert!(saved.is_empty(), "{saved:?}");
                if existing {
                    assert_eq!(std::fs::read_to_string(&first).expect("restored"), "original");
                } else {
                    assert!(!first.exists());
                }
                assert_eq!(std::fs::read_to_string(&second).expect("alias kept"), "keep secret");
                assert_eq!(
                    std::fs::read_dir(dir.join("out")).expect("out").count(),
                    if existing { 2 } else { 1 }
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn send_publication_stops_restore_original_inode_without_protected_stores() {
        use std::os::unix::fs::MetadataExt as _;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = project("send-publication-stop");
        let out = dir.join("out");
        std::fs::create_dir(&out).expect("out");
        let first = out.join("first");
        std::fs::write(&first, "old").expect("original");
        let id = std::fs::metadata(&first).expect("identity").ino();
        let grants = grants(&dir);
        let files = staged(&["out/first", "out/created/second"]);
        for stop_at in 1..=8 {
            let checks = AtomicUsize::new(0);
            let (publication, result) = grants.commit_for_send(&files, &|| {
                let check = checks.fetch_add(1, Ordering::Relaxed) + 1;
                check >= stop_at
            });
            assert!(matches!(
                publication,
                PublicationState::NotStarted | PublicationState::RolledBack
            ));
            assert!(matches!(result, Err(CommitError::Stopped)), "{stop_at}");
            assert_eq!(std::fs::metadata(&first).expect("restored identity").ino(), id);
            assert_eq!(std::fs::read_to_string(&first).expect("restored original"), "old");
            assert_eq!(std::fs::read_dir(&out).expect("out").count(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn send_publication_reports_committed_when_postcommit_backup_cleanup_fails() {
        use std::sync::Mutex;

        let dir = project("send-committed-cleanup-failure");
        let out = dir.join("out");
        let target = out.join("target");
        std::fs::create_dir(&out).expect("out directory");
        std::fs::write(&target, "old").expect("original");
        let backup = Mutex::new(None);
        let (state, result) = grants(&dir).commit_for_send(&staged(&["out/target"]), &|| {
            let mut backup = backup.lock().expect("backup");
            if backup.is_none() && std::fs::read_to_string(&target).as_deref().ok() == Some("new") {
                let name = listing(&out)
                    .into_iter()
                    .find(|name| name.ends_with(".tmp"))
                    .expect("backup");
                let path = out.join(name);
                std::fs::rename(&path, out.join("moved")).expect("move the original backup");
                std::fs::create_dir(&path).expect("interfere with cleanup");
                *backup = Some(path);
            }
            false
        });
        assert_eq!(state, PublicationState::Committed);
        let Err(CommitError::Cleanup { saved, remaining }) = result else {
            panic!("expected postcommit cleanup failure, got {result:?}");
        };
        assert_eq!(saved, ["out/target"]);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].path, "out/target");
        assert_eq!(remaining[0].set_aside, backup.into_inner().expect("backup"));
        assert_eq!(std::fs::read_to_string(&target).expect("saved output"), "new");
        assert_eq!(
            std::fs::read_to_string(out.join("moved")).expect("moved original"),
            "old"
        );
    }

    #[cfg(unix)]
    #[test]
    fn send_rollback_preserves_replacement_directory_and_reports_interference() {
        let dir = project("send-rollback-directory-interference");
        let created = dir.join("out/created");
        let moved = dir.join("out/moved");
        std::fs::create_dir(dir.join("out")).expect("out");
        let (state, result) = grants(&dir).commit_for_send(&staged(&["out/created/file"]), &|| {
            if created.is_dir() && !moved.exists() {
                std::fs::rename(&created, &moved).expect("move created directory");
                std::fs::create_dir(&created).expect("install a replacement");
            }
            moved.exists()
        });
        assert_eq!(state, PublicationState::Incomplete);
        let Err(CommitError::Rollback { cause, unrestored }) = result else {
            panic!("expected unresolved directory, got {result:?}");
        };
        assert!(matches!(*cause, CommitError::Stopped));
        assert_eq!(unrestored.len(), 1);
        assert_eq!(Path::new(&unrestored[0].path), created);
        assert!(created.is_dir());
        assert_eq!(listing(&moved), Vec::<String>::new());
    }

    #[test]
    fn send_publication_error_after_watchdog_stop_rolls_back_earlier_renames() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = project("send-publication-stop-on-error");
        let first = dir.join("out/first");
        std::fs::create_dir(dir.join("out")).expect("out");
        std::fs::write(&first, "old").expect("original");
        let grants = grants(&dir);
        let mut created = Vec::new();
        let pending = staged(&["out/first", "out/second"])
            .into_iter()
            .map(|(path, text)| {
                grants
                    .stage_on_disk(&path, &text, &mut created, &grants.guard())
                    .expect("staged")
            })
            .collect();
        let stopped = AtomicBool::new(false);
        let result = grants.publish_with_stop(
            pending,
            created,
            |candidate| {
                if candidate.path == "out/second" && std::fs::read_to_string(&first).as_deref().ok() == Some("new") {
                    candidate
                        .dir
                        .dir
                        .remove_file(&candidate.temp)
                        .expect("interfere with rename");
                    stopped.store(true, Ordering::Relaxed);
                }
                false
            },
            Some(&|| stopped.load(Ordering::Relaxed)),
        );
        assert!(stopped.load(Ordering::Relaxed));
        assert!(matches!(result, Err(CommitError::Stopped)), "{result:?}");
        assert_eq!(std::fs::read_to_string(first).expect("restored"), "old");
        assert_eq!(listing(&dir.join("out")), ["first"]);
    }

    #[test]
    fn send_publication_refuses_when_duplicate_scratch_removal_fails() {
        let dir = project("send-duplicate-scratch-removal");
        let out = dir.join("out");
        std::fs::create_dir(&out).expect("out");
        let earlier = std::sync::Mutex::new(None);
        let obstruction = std::sync::Mutex::new(None);
        let (_, result) = grants(&dir).commit_for_send(&staged(&["out/file", "out/file"]), &|| {
            let mut earlier = earlier.lock().expect("earlier scratch");
            let mut obstruction = obstruction.lock().expect("obstruction");
            if obstruction.is_some() {
                return false;
            }
            let entries = listing(&out);
            if let [first] = entries.as_slice() {
                *earlier = Some(first.clone());
            } else if let Some(first) = earlier.as_ref()
                && let Some(duplicate) = entries.into_iter().find(|entry| entry != first)
            {
                let path = out.join(duplicate);
                std::fs::remove_file(&path).expect("remove duplicate scratch");
                std::fs::create_dir(&path).expect("obstruct scratch removal");
                *obstruction = Some(path);
            }
            false
        });
        let Err(CommitError::Rollback { cause, unrestored }) = result else {
            panic!("expected unresolved scratch, got {result:?}");
        };
        assert!(matches!(*cause, CommitError::Failed { ref saved, .. } if saved.is_empty()));
        let path = obstruction.into_inner().expect("obstruction").expect("injected");
        assert_eq!(unrestored.len(), 1);
        assert_eq!(Path::new(&unrestored[0].path), path);
        assert!(path.is_dir());
        assert!(!out.join("file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn ac_run_61_p6s_gate_b_restores_original_inodes_or_reports_interference() {
        use std::os::unix::fs::MetadataExt as _;

        for interference in [None, Some(false), Some(true)] {
            let (dir, grants) = protected_writes("p6s_gate_b_rollback");
            let out = dir.join("out");
            let first = out.join("first");
            let second = out.join("second");
            let new = out.join("new");
            let refused = out.join("refused");
            let old_sizes = [1 << 20, 2 << 20];
            let ids = [(&first, old_sizes[0]), (&second, old_sizes[1])].map(|(path, size)| {
                let old = std::fs::File::create(path).expect("old output");
                old.set_len(size).expect("large old output");
                let meta = old.metadata().expect("old identity");
                (meta.dev(), meta.ino())
            });
            let paths = ["out/first", "out/second", "out/new", "out/refused"];
            let mut created = Vec::new();
            let pending = paths.map(|path| {
                grants
                    .stage_on_disk(path, "x", &mut created, &grants.guard())
                    .expect("one-byte output")
            });
            let mut set_asides = Vec::new();
            let error = grants
                .publish(pending.into(), created, |entry| {
                    if entry.path == paths[3] && new.exists() {
                        for (path, size) in [&first, &second].into_iter().zip(old_sizes) {
                            assert_eq!(std::fs::read(path).expect("already published"), b"x");
                            let aside = std::fs::read_dir(&out)
                                .expect("out")
                                .map(|entry| entry.expect("entry"))
                                .find(|entry| entry.metadata().expect("metadata").len() == size)
                                .expect("old file set aside");
                            let meta = aside.metadata().expect("aside identity");
                            set_asides.push((aside.path(), (meta.dev(), meta.ino())));
                        }
                        if let Some(replace) = interference {
                            let path = &set_asides[0].0;
                            std::fs::remove_file(path).expect("remove original");
                            if replace {
                                std::fs::write(path, "interfering file").expect("replace original");
                            }
                        }
                        std::fs::hard_link(dir.join(crate::SECRETS_FILE), &refused).expect("late store alias");
                    }
                    grants.protected_destination(entry)
                })
                .expect_err("late refusal");
            let (diagnostic, saved) = crate::sched::commit_failure("Effects", Span::default(), error);
            assert_eq!(diagnostic.code, velme_diagnostics::Code::EffectOutOfScope);
            assert!(saved.is_empty(), "{saved:?}");
            assert!(!new.exists(), "rolled back the previously absent output");
            assert_eq!(std::fs::read_to_string(&refused).expect("alias kept"), "keep secret");
            for (index, path) in [&first, &second].into_iter().enumerate() {
                if index == 0 && interference.is_some() {
                    assert_eq!(std::fs::read(path).expect("published file remains"), b"x");
                } else {
                    let meta = std::fs::metadata(path).expect("restored output");
                    assert_eq!((meta.dev(), meta.ino()), ids[index], "restored inode of {path:?}");
                    assert_eq!(meta.len(), old_sizes[index]);
                }
                let (aside, aside_id) = &set_asides[index];
                assert_eq!(*aside_id, ids[index], "set aside the original inode without a copy");
                if index == 0 && interference == Some(true) {
                    assert_eq!(
                        std::fs::read(aside).expect("interfering file kept"),
                        b"interfering file"
                    );
                } else {
                    assert!(!aside.exists(), "no set-aside left at {aside:?}");
                }
            }
            if interference.is_some() {
                let aside = set_asides[0].0.display();
                assert_eq!(
                    diagnostic.notes,
                    [format!("couldn't restore `out/first` (set-aside path: `{aside}`)")]
                );
            } else {
                assert!(diagnostic.notes.is_empty());
                assert_eq!(listing(&out), ["first", "refused", "second"]);
            }
        }
    }

    #[test]
    fn p6s_gate_b_publication_io_failure_restores_unpublished_originals() {
        let (dir, grants) = protected_writes("p6s_gate_b_io");
        let out = dir.join("out");
        let paths = ["out/first", "out/second", "out/third"];
        let mut created = Vec::new();
        let pending = paths.map(|path| {
            std::fs::write(dir.join(path), path).expect("original");
            grants
                .stage_on_disk(path, "published", &mut created, &grants.guard())
                .expect("staged")
        });
        let second_temp = out.join(&pending[1].temp);
        let mut first_checks = 0;
        let error = grants
            .publish(pending.into(), created, |entry| {
                if entry.path == paths[0] {
                    first_checks += 1;
                    if first_checks == 2 {
                        assert!(
                            paths.iter().all(|path| !dir.join(path).exists()),
                            "all originals set aside before the first publication"
                        );
                    }
                }
                if entry.path == paths[1] && std::fs::read(out.join("first")).as_deref().ok() == Some(b"published") {
                    std::fs::remove_file(&second_temp).expect("inject rename failure");
                }
                grants.protected_destination(entry)
            })
            .expect_err("mid-publication I/O failure");
        assert_eq!(first_checks, 2, "initial and final protection checks ran");
        let (diagnostic, saved) = crate::sched::commit_failure("Effects", Span::default(), error);
        assert_eq!(diagnostic.code, velme_diagnostics::Code::EffectFailed);
        assert!(diagnostic.message.contains(paths[1]));
        assert_eq!(saved, [paths[0]]);
        assert_eq!(diagnostic.notes, ["these files were saved before it failed: out/first"]);
        assert_eq!(std::fs::read(out.join("first")).expect("saved"), b"published");
        for path in &paths[1..] {
            assert_eq!(std::fs::read_to_string(dir.join(path)).expect("restored"), *path);
        }
        assert_eq!(listing(&out), ["first", "second", "third"]);
    }

    #[test]
    fn p6s_gate_b_one_replacement_with_protection_leaves_no_temp() {
        let (dir, grants) = protected_writes("p6s_gate_b_one_file");
        std::fs::write(dir.join("out/file"), "old").expect("original");
        assert_eq!(grants.commit(&staged(&["out/file"])).expect("saved"), ["out/file"]);
        assert_eq!(std::fs::read(dir.join("out/file")).expect("new file"), b"new");
        assert_eq!(listing(&dir.join("out")), ["file"]);
    }

    /// F1(c), D-201: protected names are compared under NFKC and Unicode case folding, so no spelling a
    /// case-insensitive file system takes for `velme.lock` gets past: the Kelvin sign, full-width letters, any case.
    #[test]
    fn f1c_protected_names_are_compared_folded() {
        assert_eq!(fold("VELME.LOC\u{212a}"), "velme.lock");
        assert_eq!(fold("\u{ff36}elme.toml"), "velme.toml");
        for parts in [
            vec!["out", "VELME.LOC\u{212a}"],
            vec!["out", "\u{ff36}ELME.TOML"],
            vec!["out", ".VELME", "a.txt"],
            vec!["out", "Main.VELME"],
        ] {
            assert!(protected(&parts), "{parts:?}");
        }
        for parts in [
            vec!["out", "velme.toml.txt"],
            vec!["out", "velme"],
            vec!["out", "notes.toml"],
        ] {
            assert!(!protected(&parts), "{parts:?}");
        }
        let grants = grants(Path::new("/nowhere"));
        assert_eq!(
            grants.check(Capability::Write, "out/VELME.LOC\u{212a}"),
            Err(Refusal::Protected)
        );
        assert!(
            grants.check(Capability::Read, "data/VELME.LOC\u{212a}").is_ok(),
            "reading is not protected"
        );
    }

    /// D-201: the spellings Windows reads differently are refused from the text on every platform: `\`, `:` (a stream
    /// such as `::$DATA`), control and format characters, a trailing dot or space, device names in any case and with
    /// any extension. Names that only resemble them pass.
    #[test]
    fn d_201_windows_spellings_and_control_characters_are_out_of_scope_everywhere() {
        let grants = grants(Path::new("/nowhere"));
        for (path, refusal) in [
            ("data/a\\b.txt", Refusal::Characters),
            ("data/a.txt::$DATA", Refusal::Characters),
            ("data/a:b", Refusal::Characters),
            ("data/a\u{7}.txt", Refusal::Characters),
            ("data/a\u{200b}.txt", Refusal::Characters),
            ("data/a\u{202e}txt.exe", Refusal::Characters),
            // RR4: the characters Windows forbids in a name.
            ("data/a<b", Refusal::Characters),
            ("data/a>b", Refusal::Characters),
            ("data/a\"b", Refusal::Characters),
            ("data/a|b", Refusal::Characters),
            ("data/a?b.txt", Refusal::Characters),
            ("data/*.txt", Refusal::Characters),
            ("data/a.", Refusal::WindowsName),
            ("data/a ", Refusal::WindowsName),
            ("data/sub./a.txt", Refusal::WindowsName),
            ("data/CON", Refusal::WindowsName),
            ("data/con.txt", Refusal::WindowsName),
            ("data/Nul.tar.gz", Refusal::WindowsName),
            ("data/COM1", Refusal::WindowsName),
            ("data/lpt\u{b9}.txt", Refusal::WindowsName),
            ("data/CONIN$", Refusal::WindowsName),
            ("data/../secret", Refusal::DotDot),
            ("", Refusal::Empty),
            ("elsewhere/a.txt", Refusal::Outside),
        ] {
            assert_eq!(grants.check(Capability::Read, path), Err(refusal), "{path:?}");
        }
        assert_eq!(
            grants.check(Capability::Read, &format!("data/{}", "a".repeat(1020))),
            Err(Refusal::TooLong)
        );
        for path in [
            "data/console.txt",
            "data/COM10",
            "data/a.b.txt",
            "data/.hidden",
            "data/con-fig",
        ] {
            assert!(grants.check(Capability::Read, path).is_ok(), "{path:?}");
        }
        // A drive letter only begins an absolute path inside an absolute grant.
        let drives = Grants::new(config(&["C:/data"], &[], false), PathBuf::from("/nowhere"));
        assert!(drives.check(Capability::Read, "C:/data/a.txt").is_ok());
        assert_eq!(drives.check(Capability::Read, "C:/data/C:"), Err(Refusal::Characters));
    }

    /// F10: each kind of refusal has its own reason, and a help line where there is something to change.
    #[test]
    fn f10_each_refusal_says_why() {
        let (reason, help) = Refusal::Link.words(Capability::Write);
        assert_eq!(
            reason,
            "it goes through a symbolic link, and `write_follow_symlinks` is off"
        );
        assert!(help.is_some_and(|help| help.contains("write_follow_symlinks = true")));
        let (reason, help) = Refusal::Outside.words(Capability::Read);
        assert_eq!(reason, "it isn't inside a directory granted to `read` in `velme.toml`");
        assert_eq!(
            help.as_deref(),
            Some("Add its directory to `read` under `[effects]` in `velme.toml`.")
        );
        let all = [
            Refusal::Empty,
            Refusal::TooLong,
            Refusal::DotDot,
            Refusal::Characters,
            Refusal::WindowsName,
            Refusal::Outside,
            Refusal::Protected,
            Refusal::Link,
            Refusal::LinkOutside,
        ];
        let reasons: std::collections::BTreeSet<String> =
            all.iter().map(|refusal| refusal.words(Capability::Read).0).collect();
        assert_eq!(reasons.len(), all.len(), "every kind has its own reason");
        let (code, message) = said(super::out_of_scope(
            "read",
            "data/../x",
            Capability::Read,
            Refusal::DotDot,
        ));
        assert_eq!(code, "VL0803");
        assert_eq!(
            message,
            "`G` tried to read `data/../x`, which this project doesn't allow: a path can't contain `..`."
        );
    }

    /// R-RUN-34: a temporary write that fails (here, a final name that is a directory) is `VL0608` naming the path, and
    /// what the commit made before it is removed.
    #[test]
    fn r_run_34_a_failed_temporary_write_leaves_nothing() {
        let dir = project("failed_write");
        std::fs::create_dir_all(dir.join("out/taken")).expect("a directory where a file goes");
        let grants = grants(&dir);
        match grants.commit(&staged(&["out/made/deeper/a.txt", "out/taken"])) {
            Err(CommitError::Failed { path, saved, .. }) => {
                assert_eq!(path, "out/taken");
                assert!(saved.is_empty());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(listing(&dir), ["out", "out/taken"]);
    }

    /// R3/F8: the temporary name has a fixed length, so a final name that fits never makes it too long.
    #[test]
    fn r3_temporary_names_have_a_fixed_length() {
        let dir = project("temp_names");
        let root = cap_std::fs::Dir::open_ambient_dir(&dir, cap_std::ambient_authority()).expect("dir");
        let names: Vec<String> = (0..3)
            .map(|_| super::write_temp(&root, &b"x"[..], None).expect("written"))
            .collect();
        assert!(
            names
                .iter()
                .all(|name| name.len() == names[0].len() && name.ends_with(".tmp")),
            "{names:?}"
        );
        assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), 3);
    }

    /// F9: `list_files` counts the names it scans toward `read_max_bytes`, whatever order they come in.
    #[test]
    fn f9_list_files_charges_scanned_names_to_read_max_bytes() {
        let dir = project("list_bytes");
        std::fs::create_dir_all(dir.join("data/sub")).expect("data");
        for name in ["aaaa", "bbbb", "cccc"] {
            std::fs::write(dir.join("data").join(name), "").expect("file");
        }
        let mut config = config(&["data"], &[], false);
        config.limits.insert("read_max_bytes".into(), 15);
        let grants = Grants::new(config.clone(), dir.clone());
        // 12 bytes of names, plus `sub`'s 3: just at the limit.
        assert!(grants.list_files("data", &Cell::default()).is_ok());
        config.limits.insert("read_max_bytes".into(), 14);
        let accessed = Cell::default();
        let (code, message) = said(
            Grants::new(config, dir)
                .list_files("data", &accessed)
                .expect_err("past the limit"),
        );
        assert_eq!(code, "VL0608");
        assert!(message.contains("`read_max_bytes` (14 B)"), "{message}");
        assert!(accessed.get(), "the rejected listing reached I/O");
    }

    /// F9: more than `max_list_size` files listed is `VL0606`.
    #[test]
    fn f9_list_files_stops_past_max_list_size() {
        let dir = project("list_size");
        std::fs::create_dir_all(dir.join("data")).expect("data");
        let max = usize::try_from(velme_builtins::limits::MAX_LIST_SIZE).expect("small");
        for i in 0..=max {
            std::fs::write(dir.join("data").join(format!("{i}")), "").expect("file");
        }
        let grants = grants(&dir);
        let (code, _) = said(grants.list_files("data", &Cell::default()).expect_err("one too many"));
        assert_eq!(code, "VL0606");
        std::fs::remove_file(dir.join("data/0")).expect("removed");
        assert!(matches!(grants.list_files("data", &Cell::default()), Ok(Value::List(items)) if items.len() == max));
    }

    #[cfg(unix)]
    mod unix {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        use super::super::Reach;
        use super::*;

        /// AC-RUN-32 (R-RUN-34, T-17): a link placed at a staged path after staging checked it is refused at commit
        /// with `VL0803`; the temporary files already written and the directories commit made are removed, so
        /// nothing is written, inside the grant or at the link's target.
        #[test]
        fn ac_run_32_a_link_placed_between_staging_and_commit_is_refused() {
            let dir = project("race");
            let outside = project("race_outside");
            std::fs::write(outside.join("target.txt"), "keep").expect("target");
            let grants = grants(&dir);
            let files: Vec<(String, Arc<str>)> = ["out/new/deep/a.txt", "out/b.txt"]
                .iter()
                .map(|path| {
                    let checked = grants.check(Capability::Write, path).expect("staged");
                    (checked.text, Arc::from("new"))
                })
                .collect();
            std::fs::create_dir_all(dir.join("out")).expect("out");
            symlink(outside.join("target.txt"), dir.join("out/b.txt")).expect("link");
            assert_eq!(
                grants.commit(&files),
                Err(CommitError::OutOfScope("out/b.txt".into(), Refusal::Link))
            );
            assert_eq!(listing(&dir), ["out", "out/b.txt"]);
            assert_eq!(
                std::fs::read_to_string(outside.join("target.txt")).expect("target"),
                "keep"
            );
            // A directory swapped for a link is refused the same way.
            std::fs::remove_file(dir.join("out/b.txt")).expect("unlinked");
            symlink(&outside, dir.join("out/new")).expect("link");
            assert_eq!(
                grants.commit(&files),
                Err(CommitError::OutOfScope("out/new/deep/a.txt".into(), Refusal::Link))
            );
            assert_eq!(listing(&outside), ["target.txt"]);
            std::fs::remove_file(dir.join("out/new")).expect("unlinked");
            assert_eq!(
                grants.commit(&files),
                Ok(vec!["out/new/deep/a.txt".into(), "out/b.txt".into()])
            );
            assert_eq!(
                listing(&dir),
                ["out", "out/b.txt", "out/new", "out/new/deep", "out/new/deep/a.txt"]
            );
        }

        /// F1(a): with `write_follow_symlinks` on and an absolute grant that holds the project, a link whose target is
        /// the project's `velme.lock`, or another project's, is refused as protected by the resolved target's name
        /// (the identity check is RR6's test), and the lock is untouched.
        #[test]
        fn f1a_a_followed_link_onto_velme_lock_is_protected() {
            let home = project("f1a");
            let dir = home.join("proj");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            std::fs::write(dir.join("velme.lock"), "lock").expect("lock");
            symlink(dir.join("velme.lock"), dir.join("out/notes.txt")).expect("link");
            let home_grant = std::fs::canonicalize(&home).expect("home").display().to_string();
            let grants = Grants::new(config(&[], &["out", &home_grant], true), dir.clone());
            assert_eq!(
                grants.commit(&staged(&["out/notes.txt"])),
                Err(CommitError::OutOfScope("out/notes.txt".into(), Refusal::Protected))
            );
            assert_eq!(std::fs::read_to_string(dir.join("velme.lock")).expect("lock"), "lock");
            // Another project's lock under the same grant: its name refuses it the same way.
            std::fs::create_dir_all(home.join("other")).expect("other");
            std::fs::write(home.join("other/velme.lock"), "theirs").expect("lock");
            symlink(home.join("other/velme.lock"), dir.join("out/theirs.txt")).expect("link");
            assert_eq!(
                grants.commit(&staged(&["out/theirs.txt"])),
                Err(CommitError::OutOfScope("out/theirs.txt".into(), Refusal::Protected))
            );
            assert_eq!(
                std::fs::read_to_string(home.join("other/velme.lock")).expect("lock"),
                "theirs"
            );
        }

        /// F1(a): a followed link to a directory under `.velme/` is refused as protected, even inside `out`.
        #[test]
        fn f1a_a_followed_link_into_a_velme_directory_is_protected() {
            let dir = project("f1a_dir");
            std::fs::create_dir_all(dir.join("out/.velme")).expect("hidden");
            symlink(dir.join("out/.velme"), dir.join("out/cache")).expect("link");
            let grants = Grants::new(config(&[], &["out"], true), dir.clone());
            assert_eq!(
                grants.commit(&staged(&["out/cache/a.txt"])),
                Err(CommitError::OutOfScope("out/cache/a.txt".into(), Refusal::Protected))
            );
            assert_eq!(listing(&dir.join("out/.velme")), Vec::<String>::new());
        }

        /// F1(b): a hard link to the project's `velme.lock` has a harmless name but the lock's identity, so a write to
        /// it is refused as protected.
        #[test]
        fn f1b_a_hard_link_to_velme_lock_is_protected_by_identity() {
            let dir = project("f1b");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            std::fs::write(dir.join("velme.lock"), "lock").expect("lock");
            std::fs::hard_link(dir.join("velme.lock"), dir.join("out/lock.txt")).expect("hard link");
            assert_eq!(
                grants(&dir).commit(&staged(&["out/lock.txt"])),
                Err(CommitError::OutOfScope("out/lock.txt".into(), Refusal::Protected))
            );
            assert_eq!(std::fs::read_to_string(dir.join("velme.lock")).expect("lock"), "lock");
        }

        /// F3/R2: a followed link's target is walked by handle from its grant's directory, where any link met is a
        /// race and refused, never followed by path.
        #[test]
        fn f3_a_link_met_walking_a_resolved_target_is_refused() {
            let dir = project("f3");
            std::fs::create_dir_all(dir.join("out/real")).expect("real");
            symlink(dir.join("out/real"), dir.join("out/swapped")).expect("link");
            let grants = Grants::new(config(&[], &["out"], true), dir.clone());
            let base = grants
                .open_grant(Capability::Write, 0, true, None, None)
                .expect("grant");
            let walked = grants.walk(Capability::Write, base, &["swapped".into()], true, None, None);
            assert!(matches!(
                walked,
                Err(super::super::Reach::Refused(Refusal::LinkOutside))
            ));
            // Not strict, the same link is followed to `out/real`.
            let base = grants
                .open_grant(Capability::Write, 0, false, None, None)
                .expect("grant");
            assert!(
                grants
                    .walk(Capability::Write, base, &["swapped".into()], false, None, None)
                    .is_ok()
            );
            assert_eq!(
                grants.commit(&staged(&["out/swapped/a.txt"])),
                Ok(vec!["out/swapped/a.txt".into()])
            );
            assert_eq!(
                std::fs::read_to_string(dir.join("out/real/a.txt")).expect("written"),
                "new"
            );
        }

        /// F8/R4: a replaced file keeps its permission bits, less setuid and setgid; a new file gets the default mode
        /// less the umask.
        #[test]
        fn f8_a_replaced_file_keeps_its_permissions() {
            let dir = project("f8");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            std::fs::write(dir.join("out/kept.txt"), "old").expect("old");
            std::fs::set_permissions(dir.join("out/kept.txt"), std::fs::Permissions::from_mode(0o640)).expect("mode");
            std::fs::write(dir.join("out/suid.txt"), "old").expect("old");
            std::fs::set_permissions(dir.join("out/suid.txt"), std::fs::Permissions::from_mode(0o4755)).expect("mode");
            std::fs::write(dir.join("probe"), "").expect("probe");
            let default = std::fs::metadata(dir.join("probe"))
                .expect("probe")
                .permissions()
                .mode()
                & 0o777;
            grants(&dir)
                .commit(&staged(&["out/kept.txt", "out/suid.txt", "out/fresh.txt"]))
                .expect("saved");
            let mode = |name: &str| {
                std::fs::metadata(dir.join("out").join(name))
                    .expect("file")
                    .permissions()
                    .mode()
                    & 0o7777
            };
            assert_eq!(mode("kept.txt"), 0o640);
            assert_eq!(mode("suid.txt"), 0o755);
            assert_eq!(mode("fresh.txt"), default);
            assert_eq!(std::fs::read_to_string(dir.join("out/kept.txt")).expect("new"), "new");
        }

        /// R7: `list_files` leaves out a name `read_text` would refuse, so every path it lists can be read.
        #[test]
        fn r7_list_files_skips_names_read_text_refuses() {
            let dir = project("r7");
            std::fs::create_dir_all(dir.join("data")).expect("data");
            for name in [
                "ok.txt",
                "a\\b",
                "a:b",
                "bell\u{7}",
                "con.txt",
                "trailing.",
                "zw\u{200b}",
            ] {
                std::fs::write(dir.join("data").join(name), "").expect("file");
            }
            let grants = grants(&dir);
            assert_eq!(
                grants.list_files("data", &Cell::default()).ok(),
                Some(Value::list(vec![Value::text("data/ok.txt")]))
            );
        }

        /// F1(c), on a case-insensitive volume (macOS's default): `VELME.LOC<Kelvin>` is the same file as
        /// `velme.lock`, and a write to it is refused before anything is written.
        #[cfg(target_os = "macos")]
        #[test]
        fn f1c_a_kelvin_sign_spelling_of_velme_lock_is_refused_on_disk() {
            let dir = project("f1c");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            std::fs::write(dir.join("out/velme.lock"), "lock").expect("lock");
            let alias = "out/VELME.LOC\u{212a}";
            assert_eq!(
                grants(&dir).commit(&staged(&[alias])),
                Err(CommitError::OutOfScope(alias.into(), Refusal::Protected))
            );
            assert_eq!(
                std::fs::read_to_string(dir.join("out/velme.lock")).expect("lock"),
                "lock"
            );
        }

        /// The canonical path of `path`, as an absolute grant is written.
        fn absolute(path: &Path) -> String {
            std::fs::canonicalize(path).expect("canonical").display().to_string()
        }

        /// RR1: an absolute write grant that is, or leads into, the project's `.velme/` is refused when it is opened,
        /// for `.velme` itself and for a folder inside it.
        #[test]
        fn rr1_an_absolute_grant_leading_into_velme_is_protected() {
            let home = project("rr1");
            let dir = home.join("proj");
            std::fs::create_dir_all(dir.join(".velme/artifacts")).expect("artifacts");
            symlink(dir.join(".velme/artifacts"), home.join("cache")).expect("link");
            symlink(dir.join(".velme"), home.join("state")).expect("link");
            let (cache, state) = (absolute(&home) + "/cache", absolute(&home) + "/state");
            let grants = Grants::new(config(&[], &[&cache, &state], false), dir.clone());
            for path in [format!("{cache}/x.json"), format!("{state}/x.json")] {
                assert_eq!(
                    grants.commit(&[(path.clone(), Arc::from("x"))]),
                    Err(CommitError::OutOfScope(path, Refusal::Protected))
                );
            }
            assert_eq!(listing(&dir), [".velme", ".velme/artifacts"]);
        }

        /// RR2: another project's `.velme/` reached through an absolute grant is refused by the names of the path it
        /// resolves to, the check that also sees through a Windows short name such as `VELME~1`.
        #[test]
        fn rr2_any_velme_directory_reached_by_another_name_is_protected() {
            let home = project("rr2");
            let dir = home.join("proj");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            std::fs::create_dir_all(home.join("other/.velme/sub")).expect("other");
            symlink(home.join("other/.velme/sub"), home.join("elsewhere")).expect("link");
            let elsewhere = absolute(&home) + "/elsewhere";
            let grants = Grants::new(config(&[], &[&elsewhere], false), dir);
            let path = format!("{elsewhere}/x.json");
            assert_eq!(
                grants.commit(&[(path.clone(), Arc::from("x"))]),
                Err(CommitError::OutOfScope(path, Refusal::Protected))
            );
            assert_eq!(listing(&home.join("other/.velme/sub")), Vec::<String>::new());
        }

        /// RR3: two paths reaching one file, an absolute spelling or a followed link, are one file: equal texts are
        /// written once, different texts are a conflict and nothing is written.
        #[test]
        fn rr3_paths_reaching_one_file_are_one_file() {
            let dir = project("rr3");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            let root = absolute(&dir);
            symlink(dir.join("out/a.txt"), dir.join("out/l")).expect("link");
            std::fs::write(dir.join("out/a.txt"), "old").expect("old");
            let grants = Grants::new(config(&[], &["out", &root], true), dir.clone());
            let spelled = format!("{root}/out/a.txt");
            for second in [spelled.as_str(), "out/l"] {
                let files = vec![
                    ("out/a.txt".to_owned(), Arc::from("x")),
                    (second.to_owned(), Arc::from("y")),
                ];
                assert_eq!(
                    grants.commit(&files),
                    Err(CommitError::Conflict {
                        first: "out/a.txt".into(),
                        path: second.into()
                    })
                );
                assert_eq!(std::fs::read_to_string(dir.join("out/a.txt")).expect("kept"), "old");
                let files = vec![
                    ("out/a.txt".to_owned(), Arc::from("x")),
                    (second.to_owned(), Arc::from("x")),
                ];
                assert_eq!(grants.commit(&files), Ok(vec!["out/a.txt".into()]));
                assert_eq!(std::fs::read_to_string(dir.join("out/a.txt")).expect("saved"), "x");
                std::fs::write(dir.join("out/a.txt"), "old").expect("old");
            }
            assert_eq!(listing(&dir), ["out", "out/a.txt", "out/l"]);
        }

        /// RR5: a replaced read-only file is made writable just before the rename and read-only again after it, the
        /// path taken off Unix.
        #[test]
        fn rr5_a_read_only_file_is_read_only_again_after_the_rename() {
            let dir = project("rr5");
            std::fs::write(dir.join("a.txt"), "old").expect("old");
            let mut read_only = std::fs::metadata(dir.join("a.txt")).expect("file").permissions();
            read_only.set_readonly(true);
            std::fs::set_permissions(dir.join("a.txt"), read_only).expect("read-only");
            let open = super::super::Open {
                dir: cap_std::fs::Dir::open_ambient_dir(&dir, cap_std::ambient_authority()).expect("dir"),
                path: dir.clone(),
            };
            let temp = super::super::write_temp(&open.dir, &b"new"[..], None).expect("temp");
            let after = open.dir.metadata("a.txt").expect("file").permissions();
            let staged = super::super::Staged {
                dir: open,
                temp,
                name: "a.txt".into(),
                key: ((0, 0), "a.txt".into()),
                path: "a.txt".into(),
                text: Arc::from("new"),
                after: Some(after),
            };
            super::super::replace(&staged.dir.dir, &staged.temp, &staged.name, staged.after.as_ref()).expect("renamed");
            assert_eq!(std::fs::read_to_string(dir.join("a.txt")).expect("new"), "new");
            assert!(
                std::fs::metadata(dir.join("a.txt"))
                    .expect("file")
                    .permissions()
                    .readonly()
            );
        }

        /// RR6: the identity checks are reached on their own. A followed link onto a file with a harmless name that is
        /// a hard link to `velme.lock` is refused by the file's identity, and a directory handle that is the project's
        /// `.velme/` is held by identity even when the path it was reached by says nothing.
        #[test]
        fn rr6_the_identity_checks_refuse_what_names_cannot_show() {
            let dir = project("rr6");
            std::fs::create_dir_all(dir.join("out")).expect("out");
            std::fs::create_dir_all(dir.join(".velme")).expect("state");
            std::fs::write(dir.join("velme.lock"), "lock").expect("lock");
            std::fs::hard_link(dir.join("velme.lock"), dir.join("out/h.txt")).expect("hard link");
            symlink(dir.join("out/h.txt"), dir.join("out/l.txt")).expect("link");
            let grants = Grants::new(config(&[], &["out"], true), dir.clone());
            assert_eq!(
                grants.commit(&staged(&["out/l.txt"])),
                Err(CommitError::OutOfScope("out/l.txt".into(), Refusal::Protected))
            );
            assert_eq!(std::fs::read_to_string(dir.join("velme.lock")).expect("lock"), "lock");
            let guard = grants.guard();
            let at = |path: &Path, by: &str| super::super::Open {
                dir: cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority()).expect("dir"),
                path: PathBuf::from(by),
            };
            assert!(guard.holds(&at(&dir.join(".velme"), "/no/such/path")), "by identity");
            assert!(!guard.holds(&at(&dir.join("out"), "/no/such/path")));
            assert!(
                guard.holds(&at(&dir.join("out"), &dir.join(".velme").display().to_string())),
                "by name"
            );
        }

        /// RR7: a link met when a directory or file is opened without following links, one swapped in after its kind
        /// was read, is a refusal (`VL0803`), not a failure.
        #[test]
        fn rr7_a_link_swapped_in_before_the_open_is_out_of_scope() {
            let dir = project("rr7");
            std::fs::create_dir_all(dir.join("real")).expect("real");
            std::fs::write(dir.join("file.txt"), "x").expect("file");
            symlink(dir.join("real"), dir.join("dir_link")).expect("link");
            symlink(dir.join("file.txt"), dir.join("file_link")).expect("link");
            let open = super::super::Open {
                dir: cap_std::fs::Dir::open_ambient_dir(&dir, cap_std::ambient_authority()).expect("dir"),
                path: dir.clone(),
            };
            assert!(matches!(
                super::super::child(&open, "dir_link"),
                Err(Reach::Refused(Refusal::LinkOutside))
            ));
            let error = super::super::open_file(&open.dir, "file_link").expect_err("not followed");
            assert!(matches!(
                super::super::unopened(&open.dir, "file_link", error),
                Reach::Refused(Refusal::LinkOutside)
            ));
            let error = super::super::open_file(&open.dir, "gone").expect_err("missing");
            assert!(matches!(
                super::super::unopened(&open.dir, "gone", error),
                Reach::Missing
            ));
        }
    }
}

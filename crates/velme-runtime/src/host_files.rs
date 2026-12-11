//! Host files outside the authority of a goal or record (R-SEC-14, R-SEC-20, D-271).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use cap_fs_ext::MetadataExt as _;
use cap_std::fs::{Dir, Metadata};

/// The user-level credential file (R-SEC-20).
pub const SECRETS_FILE: &str = "secrets.toml";
/// The user-level approval file (R-CLI-31).
pub const APPROVALS_FILE: &str = "approvals.toml";
/// The lock coordinating approval updates (R-CLI-31).
pub const APPROVALS_LOCK: &str = ".approvals.lock";
/// The temporary file for an atomic approval update (R-CLI-31).
pub const APPROVALS_TEMP: &str = ".approvals.tmp";

type Identity = (u64, u64);

#[derive(Debug)]
struct ProtectedFile {
    path: PathBuf,
    resolved: PathBuf,
    parent: Option<Identity>,
    file: Option<Identity>,
    name: &'static str,
}

/// The run's host-file floor, independent of the project's grants (D-263, D-271).
#[derive(Debug, Default)]
pub struct HostFiles(Vec<ProtectedFile>);

impl HostFiles {
    /// Protect stores beside the user's config, including ones that do not exist yet.
    pub fn beside_config(config: Option<&Path>) -> Self {
        let Some(dir) = config.and_then(Path::parent) else {
            return Self::default();
        };
        let parent = ambient_metadata(dir).map(identity);
        Self(
            [SECRETS_FILE, APPROVALS_FILE, APPROVALS_LOCK, APPROVALS_TEMP]
                .into_iter()
                .map(|name| {
                    let path = dir.join(name);
                    ProtectedFile {
                        resolved: resolve(&path),
                        file: ambient_metadata(&path).map(identity),
                        path,
                        parent,
                        name,
                    }
                })
                .collect(),
        )
    }

    /// Whether this operation reaches a protected name, target or identity.
    pub fn contains(&self, path: &Path) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let resolved = resolve(path);
        self.named(path)
            || self.named(&resolved)
            || ambient_metadata(&resolved).is_some_and(|meta| self.contains_file(&meta))
    }

    /// Check a destination in the actual open directory, including aliases of that directory (D-271).
    pub fn contains_at(&self, dir: &Dir, path: &Path, name: &OsStr) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let parent = dir.dir_metadata().ok().map(identity);
        let destination = dir.symlink_metadata(name);
        let is_link = destination.as_ref().is_ok_and(|meta| meta.is_symlink());
        let same_parent = || {
            parent.is_some()
                && Dir::open_ambient_dir(path, cap_std::ambient_authority())
                    .and_then(|dir| dir.dir_metadata())
                    .ok()
                    .map(identity)
                    == parent
        };
        // A link target checked by ambient path only belongs to this destination while the parent still matches.
        (is_link && !same_parent())
            || self.contains(&path.join(name))
            || (is_link && !same_parent())
            || parent.is_some_and(|id| {
                self.0.iter().any(|file| {
                    same_name(name, OsStr::new(file.name))
                        && (file.parent == Some(id)
                            || file.path.parent().and_then(ambient_metadata).map(identity) == Some(id))
                })
            })
            || destination.is_ok_and(|meta| {
                self.contains_file(&meta)
                    || meta.is_file()
                        && crate::scope::open_file(dir, Path::new(name))
                            .and_then(|file| file.metadata())
                            .is_ok_and(|meta| self.contains_file(&meta))
            })
    }

    /// Check the opened file's identity before reading or replacing it (R-SEC-20).
    pub fn contains_file(&self, meta: &Metadata) -> bool {
        let id = (meta.dev(), meta.ino());
        self.0
            .iter()
            .any(|file| file.file == Some(id) || ambient_metadata(&file.path).map(identity) == Some(id))
    }

    fn named(&self, path: &Path) -> bool {
        self.0
            .iter()
            .any(|file| below(path, &file.path) || below(path, &file.resolved) || below(path, &resolve(&file.path)))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn same_name(a: &OsStr, b: &OsStr) -> bool {
    a == b || crate::scope::fold(&a.to_string_lossy()) == crate::scope::fold(&b.to_string_lossy())
}

fn below(path: &Path, parent: &Path) -> bool {
    let mut parts = path.components();
    parent
        .components()
        .all(|part| parts.next().is_some_and(|p| same_name(p.as_os_str(), part.as_os_str())))
}

fn identity(meta: Metadata) -> Identity {
    (meta.dev(), meta.ino())
}

fn ambient_metadata(path: &Path) -> Option<Metadata> {
    let resolved = std::fs::canonicalize(path).ok()?;
    let dir = Dir::open_ambient_dir(resolved.parent()?, cap_std::ambient_authority()).ok()?;
    dir.symlink_metadata(resolved.file_name()?).ok()
}

/// Resolve existing components, retaining a missing tail so protected names are checked before creation.
pub fn resolve(path: &Path) -> PathBuf {
    let mut ancestor = path;
    let mut tail = Vec::new();
    loop {
        if let Ok(mut resolved) = std::fs::canonicalize(if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        }) {
            resolved.extend(tail.into_iter().rev());
            return resolved;
        }
        let (Some(parent), Some(name)) = (ancestor.parent(), ancestor.file_name()) else {
            return path.to_path_buf();
        };
        tail.push(name);
        ancestor = parent;
    }
}

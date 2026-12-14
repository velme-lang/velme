//! `velme.lock` (`runtime/32` §5, D-12): which artifact each goal uses.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use velme_synth::fsio::{read_file, refuse_links, sync_dir, write_temp};

use crate::store::{TMP_DIR, VELME_DIR};

pub use velme_runtime_core::lock::{Entry, LOCK_FILE, LOCK_VERSION, LockError, MAX_LOCK_BYTES};
use velme_runtime_core::lock::{Lock as CoreLock, Pins, encode};

/// The pins of one project (`runtime/32` §5): one entry per goal, sorted by (`file`, `name`) (R-ART-13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    /// The language version the pinned goals were built from.
    pub language: String,
    entries: Pins,
}

impl Lock {
    /// A lock with no entries, for source of language `language`.
    pub fn new(language: impl Into<String>) -> Self {
        Lock {
            language: language.into(),
            entries: Pins::default(),
        }
    }

    /// Where the lock of the project whose root is `project` is: `<project>/velme.lock`.
    pub fn path(project: &Path) -> PathBuf {
        project.join(LOCK_FILE)
    }

    /// Reads the lock of `project`; `None` if it has none. It must be a regular file of at most [`MAX_LOCK_BYTES`].
    pub fn read(project: &Path) -> Result<Option<Lock>, LockError> {
        Self::decode(Self::read_bytes(project)?)
    }

    pub(crate) fn decode(bytes: Option<Vec<u8>>) -> Result<Option<Lock>, LockError> {
        bytes
            .map(|bytes| {
                let text = String::from_utf8(bytes).map_err(|e| LockError::Malformed { reason: e.to_string() })?;
                Lock::parse(&text)
            })
            .transpose()
    }

    /// Exact generation bytes, using the same bounds and no-follow policy as lock loading.
    pub fn read_bytes(project: &Path) -> Result<Option<Vec<u8>>, LockError> {
        match read_file(&Lock::path(project), MAX_LOCK_BYTES) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(LockError::Unreadable { error }),
            Ok(None) => Err(LockError::Malformed {
                reason: format!("it is longer than the {MAX_LOCK_BYTES} bytes a lock may be"),
            }),
            Ok(Some(bytes)) => Ok(Some(bytes)),
        }
    }

    /// Reads the lock of `project`, which must be there: `velme gc` decides what is unused by it (`tooling/40` R-CLI-23).
    pub fn require(project: &Path) -> Result<Lock, LockError> {
        Lock::read(project)?.ok_or(LockError::Missing)
    }

    /// Reads lock text. Entries may come in any order, but each goal at most once.
    pub fn parse(text: &str) -> Result<Lock, LockError> {
        CoreLock::parse(text).map(Into::into)
    }

    /// The lock as text: the same entries always give the same bytes (R-ART-13).
    pub fn to_text(&self) -> String {
        encode(&self.language, &self.entries)
    }

    /// Writes the lock of `project`, replacing it whole: through a temporary file under `.velme/tmp/`, so a crash
    /// leaves either the old lock or the new one. A lock with the same bytes is left untouched.
    pub fn write(&self, project: &Path) -> io::Result<()> {
        write(project, &self.to_text())
    }

    /// The entries, sorted by (`file`, `name`).
    pub fn entries(&self) -> &[Entry] {
        self.entries.entries()
    }

    /// The entry of the goal `name` declared in `file`.
    pub fn entry(&self, file: &str, name: &str) -> Option<&Entry> {
        self.entries.entry(file, name)
    }

    /// Drops the entries of `file` whose goal is no longer declared: `declared` are the names it still has (R-ART-15).
    pub fn retain_declared(&mut self, file: &str, declared: &[&str]) {
        self.entries.retain_declared(file, declared);
    }

    /// Drops the entry of the goal `name` declared in `file`, if it has one.
    pub fn remove(&mut self, file: &str, name: &str) {
        self.entries.remove(file, name);
    }

    /// Pins `entry`, replacing the goal's earlier entry if it has one.
    pub fn insert(&mut self, entry: Entry) {
        self.entries.insert(entry);
    }

    pub(crate) fn pins(&self) -> &Pins {
        &self.entries
    }
}

impl From<CoreLock> for Lock {
    fn from(lock: CoreLock) -> Self {
        Self {
            language: lock.language,
            entries: lock.entries,
        }
    }
}

impl From<Lock> for CoreLock {
    fn from(lock: Lock) -> Self {
        Self {
            language: lock.language,
            entries: lock.entries,
        }
    }
}

pub(crate) fn write(project: &Path, text: &str) -> io::Result<()> {
    // Direct lock installation has no build generation or synth-log files.
    replace(project, text, &|| true, &|_| {})
}

pub(crate) fn write_guarded(
    project: &Path,
    text: &str,
    guard: &dyn Fn() -> bool,
    published: &dyn Fn(&str),
) -> io::Result<()> {
    let velme = project.join(VELME_DIR);
    // The destination inode changes on rename. The synth log's ignore file stays in place.
    crate::synth_log::ensure_gitignore(&velme)?;
    let dir = cap_std::fs::Dir::open_ambient_dir(&velme, cap_std::ambient_authority())?;
    let name = crate::synth_log::GITIGNORE;
    let not_regular = || io::Error::other(".velme/.gitignore is not a regular file");
    if !dir.symlink_metadata(name)?.is_file() {
        return Err(not_regular());
    }
    let writer = crate::scope::open_file(&dir, name)?.into_std();
    if !writer.metadata()?.is_file() {
        return Err(not_regular());
    }
    writer.lock()?;
    replace(project, text, guard, published)
}

fn replace(project: &Path, text: &str, guard: &dyn Fn() -> bool, published: &dyn Fn(&str)) -> io::Result<()> {
    let check = || {
        if guard() {
            Ok(())
        } else {
            Err(io::Error::other("the build inputs changed before publication"))
        }
    };
    let path = Lock::path(project);
    if let Ok(Some(old)) = read_file(&path, MAX_LOCK_BYTES)
        && old == text.as_bytes()
    {
        return check();
    }
    let velme = project.join(VELME_DIR);
    let tmp = velme.join(TMP_DIR);
    refuse_links(&[&velme, &tmp])?;
    fs::create_dir_all(&tmp)?;
    let temp = write_temp(&tmp, LOCK_FILE, text.as_bytes())?;
    if let Err(e) = check().and_then(|()| fs::rename(&temp, &path)) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    published(text);
    sync_dir(project)
}

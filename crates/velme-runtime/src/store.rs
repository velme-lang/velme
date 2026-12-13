//! The local artifact store (`runtime/32` §4): content-addressed, append-only, write-once files under
//! `.velme/artifacts/`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use velme_ir::{Fingerprint, ValidIr};
use velme_runtime_core::store::{ArtifactReader, decode, decode_manifest, encode, read_text};
use velme_synth::fsio::{read_file, refuse_links, sync_dir, write_temp};

use crate::artifact::{Artifact, Manifest};

/// The project directory Velme keeps its files in (`runtime/32` §4).
pub const VELME_DIR: &str = ".velme";

/// The store's directory inside [`VELME_DIR`].
pub const ARTIFACTS_DIR: &str = "artifacts";

/// Where artifacts are written before they are placed, inside [`VELME_DIR`]: beside the store, so on the same file
/// system, and never in it, so a crash mid-write leaves nothing under [`ARTIFACTS_DIR`] (R-ART-09).
pub const TMP_DIR: &str = "tmp";

/// How old a store or temporary file must be for `velme gc` to delete it (D-111).
pub const GC_MIN_AGE: Duration = Duration::from_secs(10 * 60);

/// An artifact file's name is this prefix, the artifact's hex digits and [`ARTIFACT_EXTENSION`].
const ARTIFACT_PREFIX: &str = "b3-";

/// See [`ARTIFACT_PREFIX`].
const ARTIFACT_EXTENSION: &str = ".json";

#[cfg(test)]
thread_local! {
    static ARTIFACT_READS: std::cell::RefCell<Option<Vec<Fingerprint>>> = const { std::cell::RefCell::new(None) };
}

pub use velme_runtime_core::store::{LoadError, MAX_ARTIFACT_BYTES, StoreError};

/// The artifact store of one project (`runtime/32` §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    velme: PathBuf,
    dir: PathBuf,
    tmp: PathBuf,
}

impl Store {
    /// The store of the project whose root is `project`: `<project>/.velme/artifacts/`.
    pub fn new(project: &Path) -> Self {
        let velme = project.join(VELME_DIR);
        Store {
            dir: velme.join(ARTIFACTS_DIR),
            tmp: velme.join(TMP_DIR),
            velme,
        }
    }

    /// The store's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the artifact `id` is stored: `b3-<hex>.json`.
    pub fn path(&self, id: Fingerprint) -> PathBuf {
        self.dir
            .join(format!("{ARTIFACT_PREFIX}{}{ARTIFACT_EXTENSION}", id.hex()))
    }

    /// Stores the artifact of `manifest` and `ir` and returns its address: the hash of its canonical JSON, the same on
    /// every machine that runs the same compiler version (R-ART-05). Only validated IR can be stored; the caller stores
    /// only candidates that passed full verification (R-ART-11). An artifact already stored is left as it is; a file
    /// under its name with other bytes is not that artifact, and is replaced whole (R-ART-09).
    pub fn put(&self, manifest: &Manifest, ir: &ValidIr) -> Result<Fingerprint, StoreError> {
        let (id, bytes) = encode(manifest, ir)?;
        let path = self.path(id);
        refuse_links(&[&self.velme, &self.dir, &self.tmp]).map_err(StoreError::Io)?;
        let replace = match read_file(&path, MAX_ARTIFACT_BYTES) {
            Ok(Some(old)) if old == bytes.as_bytes() => {
                self.touch(id);
                return Ok(id);
            }
            // A regular file with other bytes, or too many: not this artifact.
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            // Not a regular file, or unreadable: nothing the store wrote, so it isn't replaced blindly (R-ART-09).
            Err(e) => return Err(StoreError::Io(e)),
        };
        fs::create_dir_all(&self.dir).map_err(StoreError::Io)?;
        fs::create_dir_all(&self.tmp).map_err(StoreError::Io)?;
        let stem = format!("{ARTIFACT_PREFIX}{}", id.hex());
        let temp = write_temp(&self.tmp, &stem, bytes.as_bytes()).map_err(StoreError::Io)?;
        let placed = if replace {
            fs::rename(&temp, &path)
        } else {
            place(&temp, &path)
        };
        // Leaves no temporary file behind, whether or not the artifact was placed; a rename already moved it.
        let removed = match fs::remove_file(&temp) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
        placed
            .and(removed)
            .and_then(|()| sync_dir(&self.dir))
            .map_err(StoreError::Io)?;
        Ok(id)
    }

    /// The stored artifacts whose manifest says they were built under `key`, by address (`compiler/22` R-SYNTH-02 step
    /// 2). What a manifest claims decides nothing: the caller loads the artifact like any other (R-ART-10). A file that
    /// isn't a readable artifact is not a candidate.
    pub fn find_by_synthesis_key(&self, key: Fingerprint) -> Vec<Fingerprint> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        names
            .iter()
            .filter_map(|name| {
                let hex = name.strip_prefix(ARTIFACT_PREFIX)?.strip_suffix(ARTIFACT_EXTENSION)?;
                let id: Fingerprint = format!("b3:{hex}").parse().ok()?;
                let artifact = self.get(id).ok()?;
                (artifact.manifest.synthesis_key == key).then_some(id)
            })
            .collect()
    }

    /// Deletes the artifact files no address in `keep` names, and every file left in the temporary directory, and says how
    /// many it removed (`tooling/40` R-CLI-23, `runtime/32` R-ART-12). Only regular files named as the store names them, in
    /// lowercase hex, are touched, so a link, a directory or anything else in there stays, and a `.velme` directory that is
    /// itself a link is refused. A file modified less than `min_age` before `now` stays too, so this is safe beside a
    /// running build (D-111); `now` and `min_age` are the caller's, so a test needs no clock.
    pub fn collect(&self, keep: &[Fingerprint], now: SystemTime, min_age: Duration) -> io::Result<usize> {
        refuse_links(&[&self.velme, &self.dir, &self.tmp])?;
        let keep: Vec<String> = keep.iter().map(|id| id.hex().to_string()).collect();
        let mut removed = 0;
        for (dir, artifacts) in [(&self.dir, true), (&self.tmp, false)] {
            let entries = match fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for entry in entries {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                // A file from the future counts as recent.
                let old = entry
                    .metadata()?
                    .modified()
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age >= min_age);
                if !old {
                    continue;
                }
                let name = entry.file_name().into_string().ok();
                let doomed = if artifacts {
                    let hex = name
                        .as_deref()
                        .and_then(|n| n.strip_prefix(ARTIFACT_PREFIX)?.strip_suffix(ARTIFACT_EXTENSION));
                    hex.is_some_and(|hex| {
                        hex.len() == 64
                            && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                            && !keep.iter().any(|k| k == hex)
                    })
                } else {
                    true
                };
                if doomed {
                    fs::remove_file(entry.path())?;
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    /// Marks the artifact `id` as used just now, so `velme gc`'s age guard keeps one a running build reuses (D-111). Only a
    /// regular file is touched, and a failure is ignored: the guard is a courtesy, not a promise.
    pub fn touch(&self, id: Fingerprint) {
        let path = self.path(id);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file()) {
            let _ = fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|f| f.set_modified(SystemTime::now()));
        }
    }

    /// Reads the artifact `id`, checking that its bytes still hash to `id` and are the canonical JSON the store writes
    /// (R-ART-10). The IR in it is not validated and the manifest not cross-checked here: [`load`](crate::load) does
    /// both before trusting it.
    pub fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        #[cfg(test)]
        ARTIFACT_READS.with_borrow_mut(|reads| {
            if let Some(reads) = reads {
                reads.push(id);
            }
        });
        decode(id, &self.read(id)?)
    }

    #[cfg(test)]
    pub(crate) fn record_reads<T>(f: impl FnOnce() -> T) -> (T, Vec<Fingerprint>) {
        ARTIFACT_READS.set(Some(Vec::new()));
        let result = f();
        (result, ARTIFACT_READS.take().unwrap_or_default())
    }

    /// The manifest of artifact `id` alone, checked as [`Store::get`] checks the file: what an artifact of an older IR,
    /// which no longer decodes as IR, says it was built for (`runtime/32` R-ART-14, R-ART-27). Its claims only word a
    /// stale cause; they decide nothing (D-46).
    pub fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        decode_manifest(id, &self.read(id)?)
    }

    fn read(&self, id: Fingerprint) -> Result<String, LoadError> {
        let path = self.path(id);
        let unreadable = |path: PathBuf, error| LoadError::Unreadable { path, error };
        refuse_links(&[&self.velme, &self.dir]).map_err(|e| unreadable(path.clone(), e))?;
        let bytes = match read_file(&path, MAX_ARTIFACT_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                return Err(LoadError::Damaged {
                    id,
                    reason: format!("is longer than the {MAX_ARTIFACT_BYTES} bytes an artifact may be"),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(LoadError::Unavailable { id }),
            Err(error) => return Err(unreadable(path, error)),
        };
        read_text(id, bytes)
    }
}

/// Gives the complete file `temp` the name `path` without replacing a file already there (R-ART-09): a hard link is
/// atomic and fails if `path` exists. On a file system without hard links it falls back to a rename, which is still
/// atomic; a writer racing it can then only replace the file with the same bytes, since the name is their hash.
fn place(temp: &Path, path: &Path) -> io::Result<()> {
    match fs::hard_link(temp, path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) if !path.try_exists()? => fs::rename(temp, path),
        Err(_) => Ok(()),
    }
}

impl ArtifactReader for Store {
    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.get(id)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        self.manifest(id)
    }
}

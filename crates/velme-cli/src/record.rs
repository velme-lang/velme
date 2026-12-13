//! `--record RUN.json` (`tooling/40` R-CLI-32, `runtime/30` R-RUN-38): which paths a record may not take, and writing
//! it.

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_runtime::HostFiles;
use velme_syntax::SourceFile;

pub fn read(path: &str) -> Result<velme_runtime::RunRecord, Diagnostic> {
    let file = std::fs::File::open(path).map_err(|e| SourceFile::unreadable(path, &e))?;
    let size = file.metadata().map_err(|e| SourceFile::unreadable(path, &e))?.len();
    let bytes = read_bounded(path, file, size, velme_runtime::MAX_RECORD_BYTES)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        Diagnostic::new(
            Code::ReplayUnavailable,
            Span::default(),
            "This record can't be replayed: JSON must be UTF-8.",
        )
    })?;
    velme_runtime::RunRecord::parse(text)
}

fn read_bounded(path: &str, file: impl Read, size: u64, limit: usize) -> Result<Vec<u8>, Diagnostic> {
    let ceiling = limit as u64;
    if size > ceiling {
        return Err(velme_runtime::oversized_record());
    }
    let mut bytes = Vec::new();
    file.take(ceiling + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| SourceFile::unreadable(path, &e))?;
    if bytes.len() > limit {
        return Err(velme_runtime::oversized_record());
    }
    Ok(bytes)
}

pub fn write_diagnostic(path: String, error: &std::io::Error) -> Diagnostic {
    Diagnostic::new(Code::FileError, Span::default(), format!("I couldn't write `{path}`."))
        .with_note(error.to_string())
        .with_file(path)
}

/// `VL0902` if `record` resolves to the project's `velme.toml` or `velme.lock`, the source file, or anything under
/// `.velme`, before the run starts (D-205 (15)). Names are compared case-insensitively, as on every platform the
/// write sandbox does (`tooling/41` R-SEC-14), and links are followed.
pub fn refused(record: &str, root: &Path, source: &str, host_files: &HostFiles) -> Option<Diagnostic> {
    let resolved = resolve(Path::new(record));
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    let at = lower(&resolved);
    let protected: Vec<PathBuf> = ["velme.toml", "velme.lock", source]
        .iter()
        .map(|name| root.join(name))
        .collect();
    let hit = host_files.contains(&resolved)
        || protected.iter().any(|path| {
            let path = resolve(path);
            path == resolved || lower(&path) == at
        })
        || {
            let folder = lower(&resolve(&root.join(".velme")));
            at == folder || at.starts_with(&format!("{folder}{}", std::path::MAIN_SEPARATOR))
        };
    hit.then(|| {
        Diagnostic::new(
            Code::InvalidInput,
            Span::default(),
            format!("`--record` can't be used here: `{record}` is a file the run reads or keeps."),
        )
        .with_help(
            "choose another path, outside `.velme`, `velme.toml`, `velme.lock` the source file and the user stores",
        )
    })
}

/// `path` made absolute with the file system's own meaning for every `..`: the folder it sits in is resolved first, links
/// included (so `link/../velme.lock` is the parent of where `link` points), then the file's own name. A folder that
/// doesn't exist can't be written to, so its path stays as given.
fn resolve(path: &Path) -> PathBuf {
    let absolute = std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path));
    if let Ok(whole) = std::fs::canonicalize(&absolute) {
        return whole;
    }
    match (absolute.parent().map(std::fs::canonicalize), absolute.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => absolute,
    }
}

/// Writes the record `fill` produces to `path` atomically: to a fresh temporary file in its folder with mode `0600` on
/// Unix, through a buffer, then renamed over it. The temporary file is removed if anything fails.
pub fn write(
    path: &Path,
    host_files: &HostFiles,
    fill: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("missing record file name"))?;
    let path = std::env::current_dir()?.join(path);
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing record directory"))?;
    let dir = Dir::open_ambient_dir(parent, ambient_authority())?;
    let check = || {
        if host_files.contains_at(&dir, parent, name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the record path points to a protected user file",
            ));
        }
        Ok(())
    };
    check()?;
    let temp = format!(".{}.{}.tmp", name.to_string_lossy(), std::process::id());
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = std::io::BufWriter::new(dir.open_with(&temp, &options)?);
    let written = (|| {
        fill(&mut file)?;
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        check()?;
        dir.rename(&temp, &dir, name)
    })();
    if written.is_err() {
        let _ = dir.remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("velme-record-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".velme")).expect("dir");
        dir
    }

    #[test]
    fn ac_cli_39_record_growing_past_its_opened_size_is_refused() {
        let dir = temp("growing");
        let path = dir.join("run.json");
        let name = path.to_str().expect("path");
        std::fs::write(&path, b"{}").expect("record prefix");
        let file = std::fs::File::open(&path).expect("open record");
        let size = file.metadata().expect("opened size").len();
        assert_eq!(
            read_bounded(name, std::fs::File::open(&path).expect("open record"), size, 2).expect("at limit"),
            b"{}"
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open for append")
            .write_all(b"\n")
            .expect("grow record after the size check");
        let error = read_bounded(name, file, size, 2).expect_err("actual read exceeds the limit");
        assert_eq!(error.code, Code::ReplayUnavailable);
        assert_eq!(error.message, "This record exceeds the 512 MiB replay limit.");
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    /// D-205 (15): the files a run reads or keeps are never a record's path, however the path is spelled.
    #[test]
    fn r_cli_32_refuses_the_protected_paths_before_a_run() {
        let dir = temp("refused");
        let root = dir.canonicalize().expect("root");
        std::fs::create_dir_all(root.join("sub")).expect("sub");
        let shown = |p: &str| root.join(p).to_string_lossy().into_owned();
        for path in [
            "velme.toml",
            "velme.lock",
            "a.velme",
            ".velme/run.json",
            ".VELME/x.json",
            "./sub/../velme.toml",
        ] {
            assert!(
                refused(&shown(path), &root, "a.velme", &HostFiles::default()).is_some(),
                "{path}"
            );
        }
        for path in ["run.json", "sub/run.json", ".velmex/run.json"] {
            assert!(
                refused(&shown(path), &root, "a.velme", &HostFiles::default()).is_none(),
                "{path}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// P4q1 review item 1 (P1 security): `link/../velme.lock` means the parent of where `link` points, not of the
    /// folder holding the link, so a lexical `..` must not decide it.
    #[cfg(unix)]
    #[test]
    fn p1_a_dotdot_after_a_symlink_is_resolved_by_the_file_system() {
        let dir = temp("dotdot");
        let root = dir.canonicalize().expect("root");
        std::fs::create_dir_all(root.join("sub")).expect("sub");
        std::fs::create_dir_all(root.join("elsewhere")).expect("elsewhere");
        std::os::unix::fs::symlink(root.join("sub"), root.join("elsewhere/link")).expect("link");
        for name in ["velme.lock", "velme.toml", "a.velme"] {
            let path = root.join("elsewhere/link/..").join(name);
            assert!(
                refused(&path.to_string_lossy(), &root, "a.velme", &HostFiles::default()).is_some(),
                "{name}"
            );
        }
        let fine = root.join("elsewhere/link/../run.json");
        assert!(refused(&fine.to_string_lossy(), &root, "a.velme", &HostFiles::default()).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ac_cli_49_record_commit_refuses_a_store_alias_introduced_after_staging() {
        let dir = temp("commit-host-file");
        let store = dir.join(velme_runtime::APPROVALS_FILE);
        std::fs::write(&store, "keep").expect("store");
        let protected = HostFiles::beside_config(Some(&dir.join("config.toml")));
        let record = dir.join("run.json");
        let error = write(&record, &protected, |out| {
            out.write_all(b"record")?;
            std::fs::hard_link(&store, &record)
        })
        .expect_err("protected at commit");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(record).expect("record alias"), "keep");
        assert_eq!(std::fs::read_dir(&dir).expect("directory").count(), 3);
        #[cfg(unix)]
        {
            // p6s_gate_c2: the path and open handle see different directories at commit.
            let parent = dir.join("records");
            let relocated = dir.join("relocated");
            std::fs::create_dir(&parent).expect("records directory");
            let record = parent.join("run.json");
            let alias = relocated.join("run.json");
            let error = write(&record, &protected, |out| {
                out.write_all(b"record")?;
                std::fs::rename(&parent, &relocated)?;
                std::fs::create_dir(&parent)?;
                std::os::unix::fs::symlink(&store, &alias)
            })
            .expect_err("protected at commit after relocation");
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(
                write_diagnostic(record.display().to_string(), &error).code.as_str(),
                "VL0901"
            );
            assert_eq!(std::fs::read_link(&alias).expect("untouched symlink"), store);
            assert_eq!(std::fs::read_to_string(&store).expect("store"), "keep");
            assert_eq!(std::fs::read_dir(relocated).expect("relocated directory").count(), 1);
            assert_eq!(std::fs::read_dir(parent).expect("replacement directory").count(), 0);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_is_atomic_and_leaves_no_temporary_file() {
        let dir = temp("write");
        let path = dir.join("run.json");
        write(&path, &HostFiles::default(), |out| out.write_all(b"one\n")).expect("first");
        write(&path, &HostFiles::default(), |out| out.write_all(b"two\n")).expect("second");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "two\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777,
                0o600
            );
        }
        let leftovers = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_write_removes_its_temporary_file() {
        let dir = temp("fail");
        // The target is a directory, so the rename fails after the temporary file was written.
        let path = dir.join("taken");
        std::fs::create_dir(&path).expect("taken");
        std::fs::create_dir(path.join("inner")).expect("inner");
        assert!(write(&path, &HostFiles::default(), |out| out.write_all(b"x")).is_err());
        let leftovers = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}

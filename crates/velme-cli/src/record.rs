//! `--record RUN.json` (`tooling/40` R-CLI-32, `runtime/30` R-RUN-38): which paths a record may not take, and writing
//! it.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use velme_diagnostics::{Code, Diagnostic, Span};

/// `VL0902` if `record` resolves to the project's `velme.toml` or `velme.lock`, the source file, or anything under
/// `.velme`, before the run starts (D-205 (15)). Names are compared case-insensitively, as on every platform the
/// write sandbox does (`tooling/41` R-SEC-14), and links are followed.
pub fn refused(record: &str, root: &Path, source: &str) -> Option<Diagnostic> {
    let resolved = resolve(Path::new(record));
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    let at = lower(&resolved);
    let protected: Vec<PathBuf> = ["velme.toml", "velme.lock", source]
        .iter()
        .map(|name| root.join(name))
        .collect();
    let hit = protected.iter().any(|path| {
        let path = resolve(path);
        path == resolved || lower(&path) == at
    }) || {
        let folder = lower(&resolve(&root.join(".velme")));
        at == folder || at.starts_with(&format!("{folder}{}", std::path::MAIN_SEPARATOR))
    };
    hit.then(|| {
        Diagnostic::new(
            Code::InvalidInput,
            Span::default(),
            format!("`--record` can't be used here: `{record}` is a file the run reads or keeps."),
        )
        .with_help("choose another path, outside `.velme`, `velme.toml`, `velme.lock` and the source file")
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
pub fn write(path: &Path, fill: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = std::io::BufWriter::new(options.open(&temp)?);
        fill(&mut file)?;
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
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
            assert!(refused(&shown(path), &root, "a.velme").is_some(), "{path}");
        }
        for path in ["run.json", "sub/run.json", ".velmex/run.json"] {
            assert!(refused(&shown(path), &root, "a.velme").is_none(), "{path}");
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
            assert!(refused(&path.to_string_lossy(), &root, "a.velme").is_some(), "{name}");
        }
        let fine = root.join("elsewhere/link/../run.json");
        assert!(refused(&fine.to_string_lossy(), &root, "a.velme").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_is_atomic_and_leaves_no_temporary_file() {
        let dir = temp("write");
        let path = dir.join("run.json");
        write(&path, |out| out.write_all(b"one\n")).expect("first");
        write(&path, |out| out.write_all(b"two\n")).expect("second");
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
        assert!(write(&path, |out| out.write_all(b"x")).is_err());
        let leftovers = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}

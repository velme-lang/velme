//! Offline binding generation (D-345).
mod typescript;
use super::{Cli, Code, Diagnostic, JsonDiagnostic, LineIndex, Path, Project, exit_code, print_err, print_out};
use serde_json::json;
use std::io::{Read, Write};
use velme_runtime_core::embed::{
    BindingDetail, Snapshot,
    bindings::{self, Policy},
    native_clock,
};

const MAX: usize = 32 * 1024 * 1024;
fn invalid(message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::new(Code::InvalidInput, Default::default(), message)]
}
fn read_prefix(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(limit as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}
fn read(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let bytes = read_prefix(path, max + 1)?;
    if bytes.len() > max {
        return Err(std::io::Error::other("Binding input exceeds the size limit."));
    }
    Ok(bytes)
}

fn existing_file(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(std::io::Error::other(format!(
            "Expected a regular file at {}.",
            path.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn generate(
    cli: &Cli,
    file: &mut String,
    source: &mut Vec<u8>,
    roots: &mut Vec<String>,
    owners: &mut Vec<String>,
) -> Result<String, Vec<Diagnostic>> {
    let io = |e: std::io::Error| invalid(e.to_string());
    let project = Project::of(Path::new(&cli.file)).map_err(io)?;
    *file = project.file;
    *source = read(Path::new(&cli.file), 256 * 1024).map_err(io)?;
    let policy =
        Policy::parse(&read(Path::new(cli.policy.as_deref().unwrap_or_default()), MAX).map_err(io)?).map_err(|e| {
            match e.detail.as_deref() {
                Some(BindingDetail::Policy(reason)) => invalid(format!("Invalid binding policy: {reason}")),
                _ => invalid("Invalid binding policy. Supply ordered roots and optional event tuples."),
            }
        })?;
    roots.extend_from_slice(policy.roots());
    let optional = |path: &Path, max| match read(path, max) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    };
    let config = optional(&project.root.join("velme.toml"), 65536)?;
    let lock = optional(&project.root.join("velme.lock"), 16 * 1024 * 1024)?.unwrap_or_default();
    let store = velme_runtime::Store::new(&project.root);
    let snapshot = Snapshot {
        path: file,
        source,
        config: config.as_deref(),
        lock: &lock,
        artifacts: &[],
    };
    let binding = bindings::generate(snapshot, &policy, native_clock(), |id, limit| {
        match read_prefix(&store.path(id), limit) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Diagnostic::new(Code::InvalidInput, Default::default(), e.to_string())),
        }
    })
    .map_err(|e| {
        match e.detail.as_deref() {
            Some(BindingDetail::Unsupported(goal, path, ty, span)) => {
                owners.push(goal.clone());
                return vec![Diagnostic::new(
                    Code::InvalidInput,
                    *span,
                    format!("Unsupported binding type at {path}: {ty}."),
                )];
            }
            Some(BindingDetail::Event(goal, kind, reason)) => {
                if roots.contains(goal) {
                    owners.push(goal.clone());
                }
                return invalid(format!("Invalid event {kind:?} targeting {goal}: {reason}."));
            }
            Some(BindingDetail::Roots(names)) => owners.clone_from(names),
            _ => {}
        }
        if e.diagnostics.is_empty() {
            use velme_runtime_core::embed::HostReason;
            let reason = match e.reason {
                Some(HostReason::MalformedFrame) => "Check the program inputs, selected roots and event signatures.",
                Some(HostReason::UnsupportedType) => "A selected signature uses an unsupported type.",
                Some(HostReason::ResourceLimit) => "The program exceeds the binding size or memory limit.",
                Some(HostReason::Deadline) => "Program verification timed out.",
                Some(HostReason::Busy) => "The program is busy.",
                Some(HostReason::Cancelled) => "Verification was cancelled.",
                Some(HostReason::Disposed) => "The program has been disposed.",
                None => "Program verification failed.",
            };
            invalid(format!("Cannot generate bindings for {}. {reason}", roots.join(", ")))
        } else {
            e.diagnostics
        }
    })?;
    let mut module = Vec::new();
    let mut writer = Limited(&mut module);
    let body = std::str::from_utf8(binding.bytes.get(4..).unwrap_or_default()).map_err(|e| invalid(e.to_string()))?;
    let data = json!({"format":"velme-bindings/1","body":body,"digest":binding.digest,"slots":binding.slots});
    let escaped = data
        .to_string()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    writeln!(writer, "export const bindings = {escaped};").map_err(io)?;
    let mut declarations = Vec::new();
    typescript::emit(&mut writer, &mut Limited(&mut declarations), body, &binding.digest).map_err(io)?;
    let out = Path::new(cli.out.as_deref().unwrap_or_default());
    std::fs::create_dir_all(out).map_err(io)?;
    let target = out.join("bindings.d.mts");
    let script = out.join("bindings.mjs");
    let existed = existing_file(&target).map_err(io)?;
    existing_file(&script).map_err(io)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".bindings-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o644));
    }
    let mut temp = builder.tempfile_in(out).map_err(io)?;
    temp.write_all(&module).map_err(io)?;
    let mut types = builder.tempfile_in(out).map_err(io)?;
    types.write_all(&declarations).map_err(io)?;
    // P9d2 review finding 6: copy so rollback also works without hard links.
    // A crash between renames can still leave different digests. Regenerate the pair then.
    let backup = tempfile::tempdir_in(out).map_err(io)?;
    let old = backup.path().join("previous");
    if existed {
        std::fs::copy(&target, &old).map_err(io)?;
    }
    types.persist(&target).map_err(|e| io(e.error))?;
    if let Err(e) = temp.persist(script) {
        if existed {
            std::fs::rename(old, target).map_err(io)?;
        } else {
            std::fs::remove_file(target).map_err(io)?;
        }
        return Err(io(e.error));
    }
    Ok(binding.digest)
}
struct Limited<'a>(&'a mut Vec<u8>);
impl Write for Limited<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + buf.len() > MAX {
            return Err(std::io::Error::other("Generated file exceeds 32 MiB."));
        }
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn run(cli: &Cli) -> u8 {
    let mut file = String::new();
    let mut source = Vec::new();
    let mut roots = Vec::new();
    let mut owners = Vec::new();
    let result = generate(cli, &mut file, &mut source, &mut roots, &mut owners);
    let status = if result.is_ok() { "ok" } else { "failed" };
    let diagnostics = result.as_ref().err().map_or(&[][..], Vec::as_slice);
    if cli.json {
        let lines = LineIndex::new(std::str::from_utf8(&source).unwrap_or_default());
        let mut global = Vec::new();
        let mut grouped = std::collections::BTreeMap::new();
        for (i, d) in diagnostics.iter().enumerate() {
            let diagnostic = JsonDiagnostic::new(d, &file, &lines);
            if let Some(owner) = owners.get(i) {
                grouped.entry(owner).or_insert_with(Vec::new).push(diagnostic);
            } else {
                global.push(diagnostic);
            }
        }
        let results = roots
            .iter()
            .map(|goal| {
                let local = grouped.remove(goal).unwrap_or_default();
                let state = if result.is_err() && local.is_empty() {
                    "skipped"
                } else {
                    status
                };
                json!({"trust":velme_runtime_core::trust::Trust::default(),"goal":goal,"status":state,"diagnostics":local})
            })
            .collect::<Vec<_>>();
        let mut out =
            json!({"format":"velme-cli/1","status":status,"notices":[],"results":results,"diagnostics":global});
        if let Ok(digest) = &result
            && let Some(map) = out.as_object_mut()
        {
            map.insert(
                "bindings".into(),
                json!({"format":"velme-bindings/1","digest":digest,"files":["bindings.mjs","bindings.d.mts"]}),
            );
        }
        print_out(&format!("{out}\n"));
    } else if result.is_ok() {
        if !cli.quiet {
            print_out("Generated bindings.mjs and bindings.d.mts\n");
        }
    } else {
        print_err(&super::render::render_human(
            diagnostics,
            &file,
            std::str::from_utf8(&source).ok(),
            super::colors(cli.color).1,
        ));
    }
    if result.is_ok() { 0 } else { exit_code(diagnostics) }
}

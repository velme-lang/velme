//! Browser file admission, committed reads and detached merges (R-RUN-44).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use velme_builtins::Value;
use velme_builtins::execution::{Error, Failure};
use velme_runtime_core::config::effect_limit_help;
use velme_runtime_core::files::{
    ListFailure, MAX_PATH_BYTES, StagedFile, component_refusal, fold, protected, protected_directory,
};

use crate::HostTag::{self, BrowserResourceLimit, MalformedProtocol};
use crate::project::{MAX_MESSAGE_BYTES, MAX_PATH_COMPONENTS, SECTION_BYTES, Working, spend};

pub(super) const MAX_FILES: usize = 1_000;
pub(super) const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const FILE_ENTRY_BYTES: usize = 192;

/// One UTF-8 regular file in the browser's virtual namespace (R-RUN-44).
#[derive(Clone, Copy)]
pub struct VirtualFile<'a> {
    /// Canonical project-relative slash path.
    pub path: &'a str,
    /// File text.
    pub text: &'a str,
}

impl std::fmt::Debug for VirtualFile<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualFile")
            .field("path_bytes", &self.path.len())
            .field("text_bytes", &self.text.len())
            .finish()
    }
}

#[derive(Debug, Default)]
pub(super) struct Files {
    entries: BTreeMap<String, Arc<str>>,
    text_bytes: usize,
}

pub(super) enum MergeError<'a> {
    Limit,
    Collision,
    Obstructed { file: &'a str, descendant: &'a str },
}

impl Files {
    pub(super) fn iter(&self) -> impl Iterator<Item = VirtualFile<'_>> {
        self.entries.iter().map(|(path, text)| VirtualFile { path, text })
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.text_bytes
            + self
                .iter()
                .map(|file| FILE_ENTRY_BYTES + file.path.len())
                .sum::<usize>()
    }

    #[cfg(any(test, target_arch = "wasm32", feature = "parity"))]
    pub(super) fn changed_since<'a>(&'a self, old: &'a Self) -> impl Iterator<Item = VirtualFile<'a>> {
        self.iter()
            .filter(|file| old.entries.get(file.path).is_none_or(|text| &**text != file.text))
    }

    /// Both maps survive until the reply is encoded. Unchanged text shares its allocation.
    #[cfg(any(test, target_arch = "wasm32", feature = "parity"))]
    pub(super) fn additional_bytes(&self, current: &Self) -> usize {
        self.entries
            .iter()
            .map(|(path, text)| {
                let shared = current.entries.get(path).is_some_and(|other| Arc::ptr_eq(text, other));
                FILE_ENTRY_BYTES + path.len() + if shared { 0 } else { text.len() }
            })
            .sum()
    }

    pub(super) fn import(input: &[VirtualFile<'_>], held: Working, frame: usize) -> Result<(Self, usize), HostTag> {
        if input.len() > MAX_FILES {
            return Err(BrowserResourceLimit);
        }
        let mut remaining = MAX_MESSAGE_BYTES;
        spend(&mut remaining, frame + size_of::<u64>() + SECTION_BYTES)?;
        let mut text_bytes = 0;
        for file in input {
            if file.path.len() > MAX_PATH_BYTES {
                return Err(BrowserResourceLimit);
            }
            spend(&mut remaining, 2 * SECTION_BYTES + file.path.len() + file.text.len())?;
            text_bytes += file.text.len();
        }
        if text_bytes > MAX_FILE_BYTES {
            return Err(BrowserResourceLimit);
        }
        let wire_bytes = MAX_MESSAGE_BYTES - remaining;
        let mut working = held.available(wire_bytes)?;
        spend(&mut working, wire_bytes + input.len() * FILE_ENTRY_BYTES)?;
        let scratch = folded_path_reserve(input.iter().map(|file| file.path));
        spend(&mut working, scratch)?;
        for file in input {
            if !checked_path(file.path, false).is_ok_and(|canonical| canonical == file.path) {
                return Err(MalformedProtocol);
            }
        }
        check_paths(input.iter().map(|file| file.path)).map_err(|_| MalformedProtocol)?;
        Ok((
            Self {
                entries: input
                    .iter()
                    .map(|file| (file.path.to_owned(), Arc::from(file.text)))
                    .collect(),
                text_bytes,
            },
            working + scratch,
        ))
    }

    pub(super) fn root_obstruction<'a>(
        &self,
        mut roots: impl Iterator<Item = &'a str>,
        mut working: usize,
    ) -> Result<Option<(&str, &'a str)>, HostTag> {
        if self.entries.is_empty() {
            return Ok(None);
        }
        let Some(first) = roots.next() else {
            return Ok(None);
        };
        spend(
            &mut working,
            folded_path_reserve(self.entries.keys().map(String::as_str)) + 32 * MAX_PATH_BYTES,
        )?;
        let files: BTreeMap<_, _> = self.entries.keys().map(|path| (fold(path), path.as_str())).collect();
        for root in std::iter::once(first).chain(roots) {
            let mut path = fold(root);
            loop {
                if let Some(file) = files.get(&path) {
                    return Ok(Some((file, root)));
                }
                let Some(separator) = path.rfind('/') else { break };
                path.truncate(separator);
            }
        }
        Ok(None)
    }

    pub(super) fn merge<'a>(&'a self, batch: &'a [StagedFile], working: &mut usize) -> Result<Self, MergeError<'a>> {
        let mut count = self.entries.len();
        let mut text_bytes = self.text_bytes;
        for (path, text) in batch {
            if let Some(old) = self.entries.get(path) {
                text_bytes -= old.len();
            } else {
                count += 1;
            }
            text_bytes += text.len();
        }
        if count > MAX_FILES || text_bytes > MAX_FILE_BYTES {
            return Err(MergeError::Limit);
        }

        // The new map shares file text with the old snapshot and the staged values.
        let paths = self.entries.keys().map(String::as_str).chain(
            batch
                .iter()
                .filter(|(path, _)| !self.entries.contains_key(path))
                .map(|(path, _)| path.as_str()),
        );
        spend(working, paths.clone().map(|path| FILE_ENTRY_BYTES + path.len()).sum()).map_err(|_| MergeError::Limit)?;
        let scratch = folded_path_reserve(paths.clone());
        spend(working, scratch).map_err(|_| MergeError::Limit)?;
        check_paths(paths)?;
        *working += scratch;
        let mut entries = self.entries.clone();
        entries.extend(batch.iter().cloned());
        Ok(Self { entries, text_bytes })
    }

    pub(super) fn read(&self, path: &str, roots: &Roots, limit: u64) -> Result<Value, Failure> {
        if roots.names.contains(path) {
            return Err(Error::effect_failed("read", path, "it is a virtual directory", None).into());
        }
        let Some(text) = self.entries.get(path) else {
            let prefix = format!("{path}/");
            if self
                .entries
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(file, _)| file.starts_with(&prefix))
            {
                return Err(Error::effect_failed("read", path, "it is a virtual directory", None).into());
            }
            return Ok(Value::Nothing);
        };
        if text.len() as u64 > limit {
            return Err(read_limit("read", path, "its text exceeds `read_max_bytes`"));
        }
        Ok(Value::Text(Arc::clone(text)))
    }

    pub(super) fn list(&self, path: &str, roots: &Roots, limit: u64) -> Result<Value, Failure> {
        let prefix = format!("{path}/");
        let mut entries = self
            .entries
            .range(prefix.clone()..)
            .take_while(|(file, _)| file.starts_with(&prefix))
            .peekable();
        if entries.peek().is_none() && !roots.names.contains(path) {
            let mut component = path;
            loop {
                if self.entries.contains_key(component) {
                    return Err(ListFailure::NotDirectory.failure(path));
                }
                let Some((parent, _)) = component.rsplit_once('/') else {
                    return Err(ListFailure::Missing.failure(path));
                };
                component = parent;
            }
        }
        let mut scanned = BTreeSet::new();
        let mut bytes = 0;
        let mut listed = Vec::new();
        for (file, _) in entries {
            let Some(relative) = file.strip_prefix(&prefix) else {
                continue;
            };
            match relative.split_once('/') {
                Some((directory, _)) => {
                    if scanned.insert(directory) {
                        bytes += directory.len();
                    }
                }
                None => {
                    bytes += relative.len();
                    listed.push(Value::text(file));
                }
            }
            if bytes as u64 > limit {
                return Err(ListFailure::NamesTooLarge(limit).failure(path));
            }
        }
        if listed.len() as u64 > velme_builtins::limits::MAX_LIST_SIZE {
            return Err(velme_builtins::Error::ListTooLong {
                length: (listed.len() as u64).into(),
            }
            .into());
        }
        Ok(Value::list(listed))
    }
}

fn read_limit(action: &str, path: &str, reason: &str) -> Failure {
    Error::effect_failed(action, path, reason, effect_limit_help("read_max_bytes")).into()
}

fn folded_path_reserve<'a>(paths: impl Iterator<Item = &'a str>) -> usize {
    paths.map(|path| 32 * path.len() + FILE_ENTRY_BYTES).sum()
}

fn check_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Result<(), MergeError<'a>> {
    // Component-wise order puts a file beside its descendants and groups every spelling of a directory.
    let mut names: Vec<_> = paths
        .map(|path| (path.split('/').map(fold).collect::<Vec<_>>(), path))
        .collect();
    names.sort_unstable();
    for [(left, left_path), (right, right_path)] in names.array_windows() {
        let shared = left.iter().zip(right).take_while(|(a, b)| a == b).count();
        if !left_path
            .split('/')
            .zip(right_path.split('/'))
            .take(shared)
            .all(|(a, b)| a == b)
            || shared == left.len() && left.len() == right.len()
        {
            return Err(MergeError::Collision);
        }
        if shared == left.len() {
            return Err(MergeError::Obstructed {
                file: left_path,
                descendant: right_path,
            });
        }
    }
    Ok(())
}

fn checked_path(path: &str, directory: bool) -> Result<String, &'static str> {
    if path.len() > MAX_PATH_BYTES || path.split('/').count() > MAX_PATH_COMPONENTS {
        return Err("the path exceeds the browser path limit");
    }
    if path.starts_with('/') {
        return Err("the path must be relative to the project");
    }
    let parts: Vec<_> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() || parts.iter().any(|part| component_refusal(part).is_some()) {
        return Err("the path has an invalid component");
    }
    if if directory {
        protected_directory(&parts)
    } else {
        protected(&parts)
    } {
        return Err("the path is reserved for Velme's project files");
    }
    // A folding expansion must not turn one component into a separator or a special name.
    if parts.iter().any(|part| {
        let folded = fold(part);
        folded.contains('/') || component_refusal(&folded).is_some()
    }) {
        return Err("the path has an ambiguous spelling");
    }
    Ok(parts.join("/"))
}

#[derive(Debug, Clone)]
pub(super) struct Roots {
    names: BTreeSet<String>,
}

impl Roots {
    pub(super) fn new(roots: &[String]) -> Self {
        Self {
            names: roots.iter().filter_map(|path| checked_path(path, true).ok()).collect(),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub(super) fn authorize(&self, action: &str, path: &str) -> Result<String, Error> {
        let refuse = |reason| Error::out_of_scope(action, path, reason, None);
        let canonical = checked_path(path, action == "list").map_err(refuse)?;
        if self.names.iter().any(|root| {
            (action != "write" && canonical == *root)
                || canonical
                    .strip_prefix(root)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        }) {
            Ok(canonical)
        } else {
            Err(refuse("the path is outside the granted virtual roots"))
        }
    }
}

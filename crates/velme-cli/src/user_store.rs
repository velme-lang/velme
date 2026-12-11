//! User-owned store paths and checked Unix handles (R-CLI-31, R-SEC-20).

use std::io;
use std::path::Path;

pub fn outside_project(path: &Path, root: &Path) -> io::Result<()> {
    let root = velme_runtime::resolve_host_path(root);
    let inside = path.ancestors().take(2).any(|path| {
        let resolved = velme_runtime::resolve_host_path(path);
        resolved.starts_with(&root)
            || resolved
                .ancestors()
                .any(|at| at.to_string_lossy().eq_ignore_ascii_case(&root.to_string_lossy()))
    });
    if inside {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the user store is inside the project",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub fn directory(path: &Path, create: bool) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, fstat, mkdirat, open, openat};
    use std::path::Component;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let uid = rustix::process::geteuid().as_raw();
    let mut dir = open("/", flags, Mode::empty())?;
    #[cfg(target_os = "macos")]
    verify_acl(&dir)?;
    let mut parts = path.components().peekable();
    if parts.next() != Some(Component::RootDir) {
        return Err(untrusted());
    }
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(untrusted());
        };
        dir = match openat(&dir, name, flags, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                match mkdirat(&dir, name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => (),
                    Err(e) => return Err(e.into()),
                }
                openat(&dir, name, flags, Mode::empty())?
            }
            result => result?,
        };
        let stat = fstat(&dir)?;
        let owner = stat.st_uid == uid;
        let writable = stat.st_mode & 0o022 != 0;
        let trusted = if parts.peek().is_none() {
            owner && !writable
        } else {
            // A root-owned sticky directory cannot have its next trusted component replaced by another user.
            (owner || stat.st_uid == 0) && (!writable || stat.st_uid == 0 && stat.st_mode & 0o1000 != 0)
        };
        if !trusted {
            return Err(untrusted());
        }
        #[cfg(target_os = "macos")]
        verify_acl(&dir)?;
    }
    Ok(dir.into())
}

#[cfg(unix)]
pub fn open_regular(
    dir: &std::fs::File,
    name: &str,
    flags: rustix::fs::OFlags,
    forbidden_mode: u32,
) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::os::unix::fs::MetadataExt as _;
    let file = std::fs::File::from(openat(
        dir,
        name,
        flags | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & forbidden_mode != 0
        || meta.nlink() != 1
    {
        return Err(untrusted());
    }
    #[cfg(target_os = "macos")]
    verify_acl(&file)?;
    Ok(file)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // Darwin's descriptor-based ACL API has no Rust wrapper in the workspace.
fn verify_acl(file: &impl std::os::fd::AsFd) -> io::Result<()> {
    use libc::{c_int, c_void};
    use std::os::fd::AsRawFd as _;

    // Darwin's sys/acl.h. The ACL is queried on the same handle used for the store or directory.
    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    const ACL_NEXT_ENTRY: c_int = -1;
    const ACL_EXTENDED_DENY: c_int = 2;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, index: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }

    // SAFETY: file owns a live descriptor throughout the call. The returned ACL is released once, below.
    let acl = unsafe { acl_get_fd_np(file.as_fd().as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        // Darwin reports ENOENT for an opened file that has no extended ACL.
        return if io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
            Ok(())
        } else {
            Err(untrusted())
        };
    }
    let mut index = ACL_FIRST_ENTRY;
    let denies_only = loop {
        let mut entry = std::ptr::null_mut();
        // SAFETY: acl is live and entry is a writable out pointer.
        if unsafe { acl_get_entry(acl, index, &mut entry) } != 0 {
            // With a valid index and ACL, EINVAL marks the end of the list.
            break io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
        }
        let mut tag = 0;
        // SAFETY: entry belongs to the live ACL and tag is a writable out pointer.
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 || tag != ACL_EXTENDED_DENY {
            break false;
        }
        index = ACL_NEXT_ENTRY;
    };
    // SAFETY: acl is still live and is never used after this call.
    let freed = unsafe { acl_free(acl) };
    if denies_only && freed == 0 {
        Ok(())
    } else {
        Err(untrusted())
    }
}

#[cfg(unix)]
fn untrusted() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "the user store's file or directory isn't trusted",
    )
}

#[cfg(windows)]
pub fn reject_reparse(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    for part in path.ancestors().filter(|part| part.has_root()) {
        match std::fs::symlink_metadata(part) {
            Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the approval path has a reparse point",
                ));
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

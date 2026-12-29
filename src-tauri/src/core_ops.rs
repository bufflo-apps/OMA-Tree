//! v23 core file operations, split out of lib.rs/extras.rs so the
//! safety-critical logic (protected paths, move/copy/trash, external
//! command pipes, settings validation) can be unit-tested without
//! Tauri or GTK. No UI behaviour lives here.
//!
//! Safety rules enforced here, not just in the frontend:
//!   * A folder can never be moved into itself, including through a
//!     symlinked destination (canonical comparison, and rename
//!     errors other than EXDEV are reported instead of falling back
//!     to a recursive copy that would spread inside the source).
//!   * Cross-filesystem copy preserves mode (never widened), mtime/
//!     atime (nanoseconds), hard-link relationships, symlinks,
//!     FIFOs and device nodes; sockets are refused. Partial copies
//!     are removed and the source is kept on any failure.
//!   * System and credential paths (/etc, /usr, ~/.ssh, ...) cannot
//!     be renamed/moved/deleted and never appear as cleanup
//!     candidates.
//!   * Trash follows the freedesktop.org Trash specification:
//!     percent-encoded absolute Path (relative for a topdir trash),
//!     local DeletionDate=YYYY-MM-DDThh:mm:ss, info file reserved
//!     with O_EXCL, and a per-mount .Trash-$uid on other filesystems
//!     so file managers can restore what we trash.
//!   * Recursive copy/delete never crosses a mount point found
//!     inside the tree.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand(p: &str) -> PathBuf {
    if p.is_empty() || p == "~" {
        return home();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home().join(rest);
    }
    PathBuf::from(p)
}

/// True when something is at `p`, including a broken symlink.
pub fn path_taken(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

/// Lexically normalize an absolute path (resolve "." and ".."
/// without touching the filesystem or following symlinks).
fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
            Component::Prefix(_) => {}
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

/// Where `p` itself lives, with symlinks in its parent chain
/// resolved but the final component NOT followed. Deleting or
/// renaming a symlink acts on the link, so a link to /etc in the
/// home folder is not itself a protected path, while a real file
/// reached through a symlinked folder into /etc is.
pub fn resolve_location(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(p)
    };
    let abs = normalize_lexical(&abs);
    match (abs.parent(), abs.file_name()) {
        (Some(parent), Some(name)) => match std::fs::canonicalize(parent) {
            Ok(real_parent) => real_parent.join(name),
            Err(_) => abs,
        },
        _ => std::fs::canonicalize(&abs).unwrap_or(abs),
    }
}

/// Credential stores and system trees: the path itself and
/// everything under it are protected.
fn protected_subtrees(home_dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [
        "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/root", "/run", "/sbin",
        "/sys", "/usr", "/var",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    for rel in [
        ".ssh",
        ".gnupg",
        ".aws",
        ".azure",
        ".kube",
        ".docker",
        ".password-store",
        ".pki",
        ".config/gcloud",
        ".local/share/keyrings",
    ] {
        v.push(home_dir.join(rel));
    }
    v
}

/// Protected only as the exact path; contents stay manageable
/// (home contents, Trash contents, /tmp contents, ...).
fn protected_exact(home_dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [
        "/", "/home", "/mnt", "/media", "/opt", "/srv", "/tmp", "/dev/shm", "/run/user",
    ]
        .iter()
        .map(PathBuf::from)
        .collect();
    v.push(home_dir.to_path_buf());
    v.push(home_trash_dir(home_dir));
    v.push(home_dir.join(".local/share/oma-tree"));
    v.push(home_dir.join(".cache/oma-tree"));
    if let Some(x) = std::env::var_os("XDG_DATA_HOME") {
        v.push(PathBuf::from(x).join("oma-tree"));
    }
    if let Some(x) = std::env::var_os("XDG_CACHE_HOME") {
        v.push(PathBuf::from(x).join("oma-tree"));
    }
    v
}

/// Protected-path checker with the roots resolved once, for scans
/// that test many candidates.
pub struct ProtectedChecker {
    exact: Vec<PathBuf>,
    subtrees: Vec<PathBuf>,
    /// User-data areas inside protected system trees: contents are
    /// manageable (/dev/shm files, the per-user runtime dir,
    /// /var/tmp), the directories themselves stay exact-protected.
    exceptions: Vec<PathBuf>,
}

impl ProtectedChecker {
    pub fn new(home_dir: &Path) -> Self {
        let home_real =
            std::fs::canonicalize(home_dir).unwrap_or_else(|_| home_dir.to_path_buf());
        let mut exact = Vec::new();
        let mut subtrees = Vec::new();
        for home_form in [home_dir, home_real.as_path()] {
            for r in protected_exact(home_form) {
                exact.push(r.clone());
                exact.push(resolve_location(&r));
            }
            for r in protected_subtrees(home_form) {
                subtrees.push(r.clone());
                subtrees.push(resolve_location(&r));
            }
        }
        exact.sort();
        exact.dedup();
        subtrees.sort();
        subtrees.dedup();
        ProtectedChecker {
            exact,
            subtrees,
            exceptions: ["/dev/shm", "/run/user", "/var/tmp"]
                .iter()
                .map(PathBuf::from)
                .collect(),
        }
    }

    fn matches(&self, loc: &Path) -> bool {
        if self.exact.iter().any(|r| r == loc) {
            return true;
        }
        if self
            .exceptions
            .iter()
            .any(|e| loc != e && loc.starts_with(e))
        {
            return false;
        }
        self.subtrees.iter().any(|r| loc.starts_with(r))
    }

    /// Full check: the real location (parent symlinks resolved)
    /// and the path as spelled. The spelled form matters when
    /// ~/.ssh is itself a symlink to another disk: a file under it
    /// resolves outside the home tree but is still a credential.
    pub fn is_protected_path(&self, p: &Path) -> bool {
        if self.matches(&resolve_location(p)) {
            return true;
        }
        self.is_protected_spelled(p)
    }

    /// Spelled-path check only (no filesystem access). Cleanup
    /// scan paths come from a canonicalized root and the walk never
    /// follows symlinked folders, so the spelled form already
    /// decides protection there, without a canonicalize per file.
    pub fn is_protected_spelled(&self, p: &Path) -> bool {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("/"))
                .join(p)
        };
        self.matches(&normalize_lexical(&abs))
    }
}

/// Is `p` (a real location, see resolve_location) protected from
/// rename/move/delete and from cleanup candidacy?
pub fn is_protected_location(loc: &Path, home_dir: &Path) -> bool {
    ProtectedChecker::new(home_dir).matches(loc)
}

pub fn is_protected_path(p: &Path, home_dir: &Path) -> bool {
    ProtectedChecker::new(home_dir).is_protected_path(p)
}

pub fn is_protected(p: &Path) -> bool {
    is_protected_path(p, &home())
}

/// Cleanup candidates use the same protection: a backup file in
/// /etc or ~/.ssh is never suggested for trashing.
pub fn is_cleanup_excluded(p: &Path, home_dir: &Path) -> bool {
    is_protected_path(p, home_dir)
}

fn check_not_protected(p: &Path, action: &str) -> Result<(), String> {
    if is_protected(p) {
        Err(format!(
            "Refusing to {action} protected path: {}",
            p.display()
        ))
    } else {
        Ok(())
    }
}

/// Mount points from /proc/mounts (unescaped), for mount-crossing
/// and topdir-trash decisions.
pub fn mount_points() -> Vec<PathBuf> {
    let text = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    text.lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .map(|m| PathBuf::from(crate::scan::unescape_mount(m)))
        .collect()
}

fn is_mount_point(loc: &Path) -> bool {
    loc != Path::new("/") && mount_points().iter().any(|m| m == loc)
}

#[cfg(unix)]
fn dev_of(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    p.symlink_metadata().ok().map(|m| m.dev())
}
#[cfg(not(unix))]
fn dev_of(_p: &Path) -> Option<u64> {
    None
}

/// Before a recursive copy or delete, walk the tree (directories
/// only, symlinks not followed) and refuse if it contains a mount
/// point or a protected real path. Copying/deleting through a
/// mount found inside a folder would copy and then erase another
/// filesystem's contents.
fn preflight_recursive(root: &Path) -> Result<(), String> {
    let meta = root.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Ok(());
    }
    let root_loc = resolve_location(root);
    if is_mount_point(&root_loc) {
        return Err(format!(
            "Refusing recursive operation on mount point: {}",
            root.display()
        ));
    }
    let mounts: HashSet<PathBuf> = mount_points().into_iter().collect();
    let checker = ProtectedChecker::new(&home());
    let root_dev = dev_of(root);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => return Err(format!("Cannot read {}: {e}", dir.display())),
        };
        for entry in rd.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let child = entry.path();
            let child_loc = resolve_location(&child);
            if mounts.contains(&child_loc) || dev_of(&child) != root_dev {
                return Err(format!(
                    "Refusing recursive operation: {} contains a mount point ({})",
                    root.display(),
                    child.display()
                ));
            }
            if checker.matches(&child_loc) {
                return Err(format!(
                    "Refusing recursive operation: {} contains protected path {}",
                    root.display(),
                    child.display()
                ));
            }
            stack.push(child);
        }
    }
    Ok(())
}

/* ---------------- copy preserving mode/times/special files ---------------- */

#[cfg(unix)]
fn set_times(p: &Path, meta: &std::fs::Metadata, follow: bool) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else {
        return;
    };
    let times = [
        libc::timespec {
            tv_sec: meta.atime(),
            tv_nsec: meta.atime_nsec(),
        },
        libc::timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    ];
    let flags = if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW };
    unsafe {
        libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), flags);
    }
}
#[cfg(not(unix))]
fn set_times(_p: &Path, _meta: &std::fs::Metadata, _follow: bool) {}

#[cfg(unix)]
fn chmod_mode(p: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    // Exact mode including setuid/setgid/sticky; if the special
    // bits cannot be set (group ownership), fall back to the plain
    // permission bits. Never widen beyond the source.
    let exact = mode & 0o7777;
    match std::fs::set_permissions(p, std::fs::Permissions::from_mode(exact)) {
        Ok(()) => Ok(()),
        Err(_) if exact & 0o7000 != 0 => {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(exact & 0o777))
                .map_err(|e| format!("Cannot set permissions on {}: {e}", p.display()))
        }
        Err(e) => Err(format!("Cannot set permissions on {}: {e}", p.display())),
    }
}
#[cfg(not(unix))]
fn chmod_mode(_p: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn copy_xattrs(src: &Path, dest: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let (Ok(cs), Ok(cd)) = (
        CString::new(src.as_os_str().as_bytes()),
        CString::new(dest.as_os_str().as_bytes()),
    ) else {
        return Ok(());
    };
    unsafe {
        let size = libc::llistxattr(cs.as_ptr(), std::ptr::null_mut(), 0);
        if size <= 0 {
            return Ok(());
        }
        let mut names = vec![0u8; size as usize];
        let size = libc::llistxattr(
            cs.as_ptr(),
            names.as_mut_ptr() as *mut libc::c_char,
            names.len(),
        );
        if size <= 0 {
            return Ok(());
        }
        names.truncate(size as usize);
        for name in names.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let Ok(cname) = CString::new(name) else { continue };
            let vsize = libc::lgetxattr(cs.as_ptr(), cname.as_ptr(), std::ptr::null_mut(), 0);
            if vsize < 0 {
                continue;
            }
            let mut value = vec![0u8; vsize as usize];
            let vsize = libc::lgetxattr(
                cs.as_ptr(),
                cname.as_ptr(),
                value.as_mut_ptr() as *mut libc::c_void,
                value.len(),
            );
            if vsize < 0 {
                continue;
            }
            value.truncate(vsize as usize);
            let rc = libc::lsetxattr(
                cd.as_ptr(),
                cname.as_ptr(),
                value.as_ptr() as *const libc::c_void,
                value.len(),
                0,
            );
            // Best effort for user.*/ACL attributes (a vfat target
            // cannot hold them; failing the whole move would be
            // worse). Losing file capabilities silently would change
            // what the program may do, so that one is an error.
            if rc != 0 && name == b"security.capability" {
                return Err(format!(
                    "Cannot preserve file capabilities on {}",
                    dest.display()
                ));
            }
        }
    }
    Ok(())
}
#[cfg(not(unix))]
fn copy_xattrs(_src: &Path, _dest: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn copy_ownership(src_meta: &std::fs::Metadata, dest: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    // Only root can give files away; a normal user's copy is owned
    // by that user, exactly like mv across filesystems.
    unsafe {
        if libc::geteuid() == 0 {
            if let Ok(c) = CString::new(dest.as_os_str().as_bytes()) {
                libc::lchown(c.as_ptr(), src_meta.uid(), src_meta.gid());
            }
        }
    }
}
#[cfg(not(unix))]
fn copy_ownership(_m: &std::fs::Metadata, _d: &Path) {}

/// Copy file data, keeping holes sparse (SEEK_DATA/SEEK_HOLE) so a
/// sparse image does not expand to its full logical size.
fn copy_file_data(src: &mut std::fs::File, dest: &mut std::fs::File, size: u64) -> Result<(), String> {
    const CHUNK: usize = 1024 * 1024;
    let mut buf = vec![0u8; CHUNK];
    let copy_range = |src: &mut std::fs::File,
                      dest: &mut std::fs::File,
                      start: u64,
                      end: u64,
                      buf: &mut [u8]|
     -> Result<(), String> {
        src.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        dest.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let mut left = end.saturating_sub(start);
        while left > 0 {
            let want = (left as usize).min(buf.len());
            let n = src.read(&mut buf[..want]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            dest.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            left -= n as u64;
        }
        Ok(())
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = src.as_raw_fd();
        let seek = |what: i32, from: u64| -> Result<u64, i32> {
            let rc = unsafe { libc::lseek(fd, from as libc::off_t, what) };
            if rc < 0 {
                Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
            } else {
                Ok(rc as u64)
            }
        };
        match seek(libc::SEEK_DATA, 0) {
            Ok(mut data) => {
                loop {
                    let hole = seek(libc::SEEK_HOLE, data).unwrap_or(size);
                    copy_range(src, dest, data, hole.min(size), &mut buf)?;
                    if hole >= size {
                        break;
                    }
                    match seek(libc::SEEK_DATA, hole) {
                        Ok(next) => data = next,
                        Err(_) => break, // ENXIO: rest is a hole
                    }
                }
                dest.set_len(size).map_err(|e| e.to_string())?;
                return Ok(());
            }
            Err(e) if e == libc::ENXIO => {
                // Entirely a hole.
                dest.set_len(size).map_err(|e| e.to_string())?;
                return Ok(());
            }
            Err(_) => {} // filesystem without SEEK_DATA: plain copy
        }
    }
    copy_range(src, dest, 0, size, &mut buf)?;
    dest.set_len(size).map_err(|e| e.to_string())
}

fn copy_recursive_inner(
    src: &Path,
    dest: &Path,
    hardlinks: &mut HashMap<(u64, u64), PathBuf>,
) -> Result<(), String> {
    let meta = src.symlink_metadata().map_err(|e| e.to_string())?;
    let ft = meta.file_type();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::MetadataExt;
        meta.mode()
    };
    #[cfg(not(unix))]
    let mode = 0o644u32;

    if ft.is_symlink() {
        #[cfg(unix)]
        {
            let target = std::fs::read_link(src).map_err(|e| e.to_string())?;
            std::os::unix::fs::symlink(&target, dest).map_err(|e| e.to_string())?;
            copy_ownership(&meta, dest);
            let _ = copy_xattrs(src, dest);
            set_times(dest, &meta, false);
            return Ok(());
        }
        #[cfg(not(unix))]
        return Err("Symlink copy not supported".into());
    }

    if ft.is_dir() {
        // Create writable by owner only while filling; the exact
        // source mode (which may be read-only) is applied after the
        // children, together with the timestamps, so neither is
        // disturbed by creating entries.
        std::fs::create_dir(dest).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o700));
        }
        let entries: Vec<_> = std::fs::read_dir(src)
            .map_err(|e| format!("Cannot read {}: {e}", src.display()))?
            .flatten()
            .collect();
        for entry in entries {
            copy_recursive_inner(&entry.path(), &dest.join(entry.file_name()), hardlinks)?;
        }
        copy_ownership(&meta, dest);
        copy_xattrs(src, dest)?;
        chmod_mode(dest, mode)?;
        set_times(dest, &meta, true);
        return Ok(());
    }

    if ft.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() > 1 {
                let key = (meta.dev(), meta.ino());
                if let Some(first) = hardlinks.get(&key) {
                    // Same inode already copied inside this tree:
                    // link instead of duplicating the content.
                    if std::fs::hard_link(first, dest).is_ok() {
                        return Ok(());
                    }
                } else {
                    hardlinks.insert(key, dest.to_path_buf());
                }
            }
        }
        let mut input = std::fs::File::open(src)
            .map_err(|e| format!("Cannot open {}: {e}", src.display()))?;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|e| format!("Cannot create {}: {e}", dest.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Never wider than the source while data is in flight.
            let _ = output.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        copy_file_data(&mut input, &mut output, meta.len())?;
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        copy_ownership(&meta, dest);
        copy_xattrs(src, dest)?;
        chmod_mode(dest, mode)?;
        set_times(dest, &meta, true);
        return Ok(());
    }

    // Special files: recreate the node instead of opening it.
    // Opening a FIFO for reading blocks until a writer appears,
    // which is how a cross-filesystem move/trash used to hang
    // forever.
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let c = CString::new(dest.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        if ft.is_fifo() {
            let rc = unsafe { libc::mkfifo(c.as_ptr(), 0o600) };
            if rc != 0 {
                return Err(format!(
                    "Cannot recreate FIFO {}: {}",
                    dest.display(),
                    std::io::Error::last_os_error()
                ));
            }
        } else if ft.is_char_device() || ft.is_block_device() {
            let rc = unsafe { libc::mknod(c.as_ptr(), mode, meta.rdev()) };
            if rc != 0 {
                return Err(format!(
                    "Cannot recreate device {}: {}",
                    dest.display(),
                    std::io::Error::last_os_error()
                ));
            }
        } else if ft.is_socket() {
            return Err(format!(
                "Cannot move socket file {} (a socket cannot be copied; stop the program using it and delete the socket)",
                src.display()
            ));
        } else {
            return Err(format!("Cannot copy special file {}", src.display()));
        }
        copy_ownership(&meta, dest);
        let _ = copy_xattrs(src, dest);
        chmod_mode(dest, mode)?;
        set_times(dest, &meta, true);
        Ok(())
    }
    #[cfg(not(unix))]
    Err(format!("Cannot copy special file {}", src.display()))
}

/// Copy `src` to `dest` (which must not exist), preserving mode,
/// timestamps, hard links, symlinks and special files. Refuses a
/// destination inside the source itself, however it is spelled.
pub fn copy_recursive(src: &Path, dest: &Path) -> Result<(), String> {
    let src_meta = src.symlink_metadata().map_err(|e| e.to_string())?;
    if src_meta.is_dir() {
        let src_loc = resolve_location(src);
        let dest_parent_loc = dest
            .parent()
            .map(resolve_location)
            .unwrap_or_else(|| PathBuf::from("/"));
        if dest_parent_loc.starts_with(&src_loc) {
            return Err(format!(
                "Cannot copy a folder into itself: {} -> {}",
                src.display(),
                dest.display()
            ));
        }
        preflight_recursive(src)?;
    }
    if path_taken(dest) {
        return Err(format!("Already exists: {}", dest.display()));
    }
    let mut hardlinks = HashMap::new();
    copy_recursive_inner(src, dest, &mut hardlinks)
}

/// Remove a file, symlink, special file or whole tree. Symlinks are
/// removed, never followed. Read-only folders inside the tree are
/// made owner-writable so an explicitly confirmed delete can
/// finish; mount points inside the tree stop the operation before
/// anything is removed.
pub fn remove_recursive(p: &Path) -> Result<(), String> {
    let meta = p.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return std::fs::remove_file(p).map_err(|e| e.to_string());
    }
    preflight_recursive(p)?;
    fn remove_dir_tree(dir: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(m) = dir.symlink_metadata() {
                let mode = m.permissions().mode();
                if mode & 0o700 != 0o700 {
                    let _ = std::fs::set_permissions(
                        dir,
                        std::fs::Permissions::from_mode(mode | 0o700),
                    );
                }
            }
        }
        for entry in std::fs::read_dir(dir)
            .map_err(|e| format!("Cannot read {}: {e}", dir.display()))?
            .flatten()
        {
            let child = entry.path();
            let ft = entry.file_type().map_err(|e| e.to_string())?;
            if ft.is_dir() && !ft.is_symlink() {
                remove_dir_tree(&child)?;
            } else {
                std::fs::remove_file(&child)
                    .map_err(|e| format!("Cannot delete {}: {e}", child.display()))?;
            }
        }
        std::fs::remove_dir(dir).map_err(|e| format!("Cannot delete {}: {e}", dir.display()))
    }
    remove_dir_tree(p)
}

fn is_exdev(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(libc::EXDEV)
}

/// Move `src` into `dest_dir`. Same-filesystem rename; only a real
/// cross-filesystem error (EXDEV) falls back to copy+delete, with
/// the partial copy removed and the source kept on failure. Any
/// other rename error (permission, into-itself, ...) is reported
/// as-is instead of being masked by a recursive copy.
pub fn move_into(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    check_not_protected(src, "move")?;
    let src_meta = src
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", src.display()))?;
    if !dest_dir.is_dir() {
        return Err(format!("Not a folder: {}", dest_dir.display()));
    }
    let name = src.file_name().ok_or("Invalid source")?;
    let dest = dest_dir.join(name);
    let dest_dir_loc = std::fs::canonicalize(dest_dir)
        .map_err(|e| format!("{}: {e}", dest_dir.display()))?;
    let src_loc = resolve_location(src);
    if dest_dir_loc.join(name) == src_loc {
        return Err("Same folder".into());
    }
    if src_meta.is_dir() && dest_dir_loc.starts_with(&src_loc) {
        return Err(format!(
            "Cannot move a folder into itself: {} -> {}",
            src.display(),
            dest_dir.display()
        ));
    }
    if path_taken(&dest) {
        return Err(format!("Already exists: {}", dest.display()));
    }
    match std::fs::rename(src, &dest) {
        Ok(()) => Ok(dest),
        Err(e) if is_exdev(&e) => {
            if let Err(copy_err) = copy_recursive(src, &dest) {
                // Remove the partial copy; the source is untouched.
                if path_taken(&dest) {
                    let _ = remove_recursive(&dest);
                }
                return Err(copy_err);
            }
            remove_recursive(src).map_err(|e| {
                format!(
                    "Copied to {} but could not remove the original {}: {e}",
                    dest.display(),
                    src.display()
                )
            })?;
            Ok(dest)
        }
        Err(e) => Err(format!(
            "Cannot move {} to {}: {e}",
            src.display(),
            dest.display()
        )),
    }
}

pub fn rename_checked(src: &Path, new_name: &str) -> Result<PathBuf, String> {
    check_not_protected(src, "rename")?;
    let new_name = new_name.trim();
    if new_name.is_empty()
        || new_name.contains('/')
        || new_name.contains('\0')
        || new_name == "."
        || new_name == ".."
    {
        return Err("Invalid name".into());
    }
    let dest = src.parent().ok_or("No parent folder")?.join(new_name);
    if resolve_location(&dest) == resolve_location(src) {
        return Err("Same name".into());
    }
    if path_taken(&dest) {
        return Err(format!("Already exists: {}", dest.display()));
    }
    std::fs::rename(src, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/* ---------------- freedesktop Trash ---------------- */

/// Home trash directory. XDG_DATA_HOME is honoured so the desktop
/// file manager sees the same trash; inside Flatpak (host
/// filesystem) the real home trash is used instead of the app's
/// private data directory, which no file manager would show.
pub fn home_trash_dir(home_dir: &Path) -> PathBuf {
    if std::env::var_os("FLATPAK_ID").is_none() {
        if let Some(x) = std::env::var_os("XDG_DATA_HOME") {
            let x = PathBuf::from(x);
            if x.is_absolute() {
                return x.join("Trash");
            }
        }
    }
    home_dir.join(".local/share/Trash")
}

/// Percent-encode a path for a .trashinfo Path= line: UTF-8 bytes,
/// keeping only unreserved characters and '/'.
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// DeletionDate in local time, YYYY-MM-DDThh:mm:ss, as the
/// freedesktop Trash specification requires. (The old code wrote
/// raw epoch seconds, which file managers could not parse, so
/// restore was broken.)
pub fn trash_deletion_date(secs: i64) -> String {
    #[cfg(unix)]
    unsafe {
        let time = secs as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&time, &mut tm).is_null() {
            return format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec
            );
        }
    }
    // Fallback (UTC civil date) if localtime fails.
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil-from-days algorithm.
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn trash_info_content(path_for_info: &str, secs: i64) -> String {
    format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode_path(path_for_info),
        trash_deletion_date(secs)
    )
}

/// Longest mount point containing `loc`, if any.
fn topdir_of(loc: &Path) -> Option<PathBuf> {
    mount_points()
        .into_iter()
        .filter(|m| loc.starts_with(m))
        .max_by_key(|m| m.as_os_str().len())
}

#[cfg(unix)]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}
#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

/// Choose the trash for `src_loc`: the home trash when it is on the
/// same filesystem, otherwise the topdir trash on the source's
/// mount ($topdir/.Trash/$uid when a sticky .Trash exists, else
/// $topdir/.Trash-$uid), falling back to the home trash when the
/// topdir is not writable. Returns (trash_root, Option<topdir>);
/// for a topdir trash the info Path is relative to the topdir.
fn trash_for(src_loc: &Path, home_dir: &Path) -> (PathBuf, Option<PathBuf>) {
    let home_trash = home_trash_dir(home_dir);
    let src_dev = src_loc.parent().and_then(dev_of).or_else(|| dev_of(src_loc));
    // Device of the home trash (its nearest existing ancestor).
    let mut probe = home_trash.as_path();
    let home_dev = loop {
        if let Some(d) = dev_of(probe) {
            break Some(d);
        }
        match probe.parent() {
            Some(p) => probe = p,
            None => break None,
        }
    };
    if src_dev.is_some() && src_dev == home_dev {
        return (home_trash, None);
    }
    if let Some(top) = topdir_of(src_loc) {
        if top != Path::new("/") || src_dev != home_dev {
            let candidates = {
                let shared = top.join(".Trash");
                #[cfg(unix)]
                let sticky = {
                    use std::os::unix::fs::MetadataExt;
                    shared
                        .symlink_metadata()
                        .map(|m| m.is_dir() && m.mode() & 0o1000 != 0)
                        .unwrap_or(false)
                };
                #[cfg(not(unix))]
                let sticky = false;
                if sticky {
                    vec![shared.join(uid().to_string())]
                } else {
                    vec![top.join(format!(".Trash-{}", uid()))]
                }
            };
            for cand in candidates {
                if std::fs::create_dir_all(cand.join("files")).is_ok()
                    && std::fs::create_dir_all(cand.join("info")).is_ok()
                {
                    return (cand, Some(top));
                }
            }
        }
    }
    (home_trash, None)
}

/// Move `src` to the trash, or delete it permanently when asked.
/// The info file is reserved with O_EXCL before the move, so two
/// items trashed at once can never share a name; on failure both
/// the info file and any partial copy are removed and the source
/// is kept.
pub fn delete_path_impl(src: &Path, permanent: bool, home_dir: &Path) -> Result<(), String> {
    check_not_protected(src, "delete")?;
    let _meta = src
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", src.display()))?;
    if permanent {
        return remove_recursive(src);
    }
    let src_loc = resolve_location(src);
    let (trash, topdir) = trash_for(&src_loc, home_dir);
    let files_dir = trash.join("files");
    let info_dir = trash.join("info");
    std::fs::create_dir_all(&files_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&info_dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A trash we create is private; an existing one keeps its mode.
        for d in [&trash, &files_dir, &info_dir] {
            if let Ok(m) = d.symlink_metadata() {
                if m.permissions().mode() & 0o077 != 0 && d == &trash {
                    // Only tighten a trash under our own home.
                    if trash.starts_with(home_dir) {
                        let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
                    }
                }
            }
        }
    }
    let base = src
        .file_name()
        .ok_or("Invalid path")?
        .to_string_lossy()
        .to_string();
    let path_for_info = match &topdir {
        Some(top) => src_loc
            .strip_prefix(top)
            .map(|r| r.to_string_lossy().to_string())
            .unwrap_or_else(|_| src_loc.to_string_lossy().to_string()),
        None => src_loc.to_string_lossy().to_string(),
    };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let info_text = trash_info_content(&path_for_info, secs);

    // Reserve a unique name: info file first with O_EXCL, and the
    // files/ slot must be free (including a broken symlink).
    let mut name = base.clone();
    let mut n = 1u32;
    let (info_path, dest) = loop {
        let info_path = info_dir.join(format!("{name}.trashinfo"));
        let dest = files_dir.join(&name);
        if !path_taken(&dest) {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&info_path)
            {
                Ok(mut f) => {
                    if let Err(e) = f.write_all(info_text.as_bytes()) {
                        let _ = std::fs::remove_file(&info_path);
                        return Err(e.to_string());
                    }
                    break (info_path, dest);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        n += 1;
        name = format!("{base}.{n}");
        if n > 100_000 {
            return Err("Trash name collision loop".into());
        }
    };

    let result = match std::fs::rename(src, &dest) {
        Ok(()) => Ok(()),
        Err(e) if is_exdev(&e) => match copy_recursive(src, &dest) {
            Ok(()) => remove_recursive(src).map_err(|e| {
                format!(
                    "Copied to trash but could not remove the original {}: {e}",
                    src.display()
                )
            }),
            Err(copy_err) => {
                if path_taken(&dest) {
                    let _ = remove_recursive(&dest);
                }
                Err(copy_err)
            }
        },
        Err(e) => Err(format!("Cannot move {} to trash: {e}", src.display())),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&info_path);
    }
    result
}

/* ---------------- unique output files (no overwrite, no race) ---------------- */

/// Create `dir/name` (or name-2, name-3, ...) with O_EXCL and
/// return the path and open file. A broken symlink at the first
/// candidate is treated as taken, never followed.
pub fn create_unique_file(
    dir: &Path,
    name: &str,
) -> Result<(PathBuf, std::fs::File), String> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let mut candidate = name.to_string();
    let mut n = 1u32;
    loop {
        let dest = dir.join(&candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
        {
            Ok(f) => return Ok((dest, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
                candidate = format!("{stem}-{n}{ext}");
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/* ---------------- external commands: drained pipes + timeout ---------------- */

/// Run a command with a timeout; returns (success, stdout, stderr).
/// Both pipes are drained on separate threads while the child runs:
/// the old version waited for exit before reading, so a tool that
/// printed more than the pipe buffer (~64 KiB) blocked forever on
/// write, deadlocked, and was killed at the timeout. Retained
/// output is capped (the rest is drained and discarded) so a
/// runaway tool cannot exhaust memory. The child runs in its own
/// process group and the whole group is killed on timeout, so
/// grandchildren holding the pipes cannot hang the caller either.
pub fn run_timeout(mut cmd: Command, secs: u64) -> Result<(bool, String, String), String> {
    const RETAIN: usize = 4 * 1024 * 1024;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id() as i32;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        if let Some(mut pipe) = pipe {
            std::thread::spawn(move || {
                let mut kept: Vec<u8> = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    match pipe.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if kept.len() < RETAIN {
                                let take = (RETAIN - kept.len()).min(n);
                                kept.extend_from_slice(&buf[..take]);
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = tx.send(kept);
            });
        } else {
            let _ = tx.send(Vec::new());
        }
        rx
    };
    let out_rx = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let err_rx = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    let kill_group = |child: &mut std::process::Child| {
        #[cfg(unix)]
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    kill_group(&mut child);
                    return Err("timeout".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    // Child exited; pipes should reach EOF at once. If a grandchild
    // inherited them and keeps them open, do not hang past the
    // deadline: kill the group and report the timeout.
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let stdout = match out_rx.recv_timeout(remaining) {
        Ok(v) => v,
        Err(_) => {
            kill_group(&mut child);
            return Err("timeout".into());
        }
    };
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let stderr = match err_rx.recv_timeout(remaining) {
        Ok(v) => v,
        Err(_) => {
            kill_group(&mut child);
            return Err("timeout".into());
        }
    };
    Ok((
        status.success(),
        String::from_utf8_lossy(&stdout).to_string(),
        String::from_utf8_lossy(&stderr).to_string(),
    ))
}

/* ---------------- settings file structure ---------------- */

/// Structural validation of a settings backup/restore file. Per-key
/// value validation (language, theme, bookmarks shape, ...) is done
/// by the frontend, which can keep the valid keys and report the
/// skipped ones; here we only refuse files that are not a settings
/// object at all, so a broken file is never applied or saved.
pub fn validate_settings_json(content: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(content).map_err(|e| format!("Invalid settings JSON: {e}"))?;
    let obj = value
        .as_object()
        .ok_or("Settings file is not a JSON object")?;
    if let Some(settings) = obj.get("settings") {
        if !settings.is_object() {
            return Err("Settings file: \"settings\" is not an object".into());
        }
    } else {
        return Err("Settings file has no \"settings\" object".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omatree-core-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn move_into_itself_via_symlink_is_blocked() {
        let root = temp_root("selfmove");
        let src = root.join("a");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("f.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&src, root.join("link")).unwrap();
        // Textually root/link/sub is not inside root/a; canonically it is.
        let err = move_into(&src, &root.join("link/sub")).unwrap_err();
        assert!(err.contains("into itself"), "{err}");
        // Nothing spread inside the source, source intact.
        assert!(src.join("f.txt").exists());
        assert!(!src.join("sub/a").exists());
        // Direct self-move and same-folder via symlink also blocked.
        assert!(move_into(&src, &src.join("sub")).is_err());
        assert!(move_into(&src, &root.join("link").parent().unwrap().to_path_buf()).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn copy_preserves_mode_times_fifo_symlink_hardlink() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = temp_root("copy");
        let src = root.join("src");
        std::fs::create_dir_all(src.join("ro")).unwrap();
        std::fs::write(src.join("secret.txt"), "data").unwrap();
        std::fs::set_permissions(src.join("secret.txt"), std::fs::Permissions::from_mode(0o600))
            .unwrap();
        std::fs::write(src.join("ro/inner.txt"), "y").unwrap();
        std::fs::set_permissions(src.join("ro"), std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::hard_link(src.join("secret.txt"), src.join("secret-hard.txt")).unwrap();
        std::os::unix::fs::symlink("secret.txt", src.join("link.txt")).unwrap();
        let fifo = src.join("pipe");
        {
            let c = std::ffi::CString::new(fifo.as_os_str().to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o640) }, 0);
        }
        // Old, distinctive mtime with nanoseconds.
        let old = libc::timespec {
            tv_sec: 1_000_000_000,
            tv_nsec: 123_456_789,
        };
        for p in [src.join("secret.txt"), src.join("ro")] {
            let c = std::ffi::CString::new(p.as_os_str().to_str().unwrap()).unwrap();
            let times = [old, old];
            assert_eq!(
                unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) },
                0
            );
        }
        // Extended attribute, where the filesystem supports it.
        let xattr_set = {
            let c = std::ffi::CString::new(src.join("secret.txt").as_os_str().to_str().unwrap())
                .unwrap();
            let name = std::ffi::CString::new("user.omatree").unwrap();
            unsafe {
                libc::setxattr(
                    c.as_ptr(),
                    name.as_ptr(),
                    b"yes".as_ptr() as *const libc::c_void,
                    3,
                    0,
                ) == 0
            }
        };
        let dest = root.join("dest");
        copy_recursive(&src, &dest).unwrap();
        if xattr_set {
            let c = std::ffi::CString::new(dest.join("secret.txt").as_os_str().to_str().unwrap())
                .unwrap();
            let name = std::ffi::CString::new("user.omatree").unwrap();
            let mut buf = [0u8; 16];
            let n = unsafe {
                libc::getxattr(
                    c.as_ptr(),
                    name.as_ptr(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            assert_eq!(&buf[..n as usize], b"yes", "xattr not preserved");
        }
        let m = dest.join("secret.txt").symlink_metadata().unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600, "mode widened");
        assert_eq!(m.mtime(), 1_000_000_000);
        assert_eq!(m.mtime_nsec(), 123_456_789);
        let dm = dest.join("ro").symlink_metadata().unwrap();
        assert_eq!(dm.permissions().mode() & 0o777, 0o500);
        assert_eq!(dm.mtime(), 1_000_000_000);
        assert!(dest.join("ro/inner.txt").exists());
        // Hard link relationship kept inside the copy.
        assert_eq!(
            dest.join("secret.txt").symlink_metadata().unwrap().ino(),
            dest.join("secret-hard.txt")
                .symlink_metadata()
                .unwrap()
                .ino()
        );
        // Symlink copied as a link, FIFO recreated as a FIFO (the
        // copy returning at all proves it was not opened).
        assert_eq!(
            std::fs::read_link(dest.join("link.txt")).unwrap(),
            PathBuf::from("secret.txt")
        );
        use std::os::unix::fs::FileTypeExt;
        assert!(dest.join("pipe").symlink_metadata().unwrap().file_type().is_fifo());
        assert_eq!(
            dest.join("pipe").symlink_metadata().unwrap().permissions().mode() & 0o777,
            0o640
        );
        // Cleanup: make read-only dir writable first.
        let _ = std::fs::set_permissions(dest.join("ro"), std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(src.join("ro"), std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn copy_socket_is_refused_and_source_kept() {
        use std::os::unix::net::UnixListener;
        let root = temp_root("socket");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let _listener = UnixListener::bind(src.join("sock")).unwrap();
        let dest = root.join("dest");
        let err = copy_recursive(&src, &dest).unwrap_err();
        assert!(err.contains("socket"), "{err}");
        assert!(src.join("sock").exists());
        drop(_listener);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn protected_paths() {
        let root = temp_root("protected");
        let fake_home = root.join("home");
        std::fs::create_dir_all(fake_home.join(".ssh")).unwrap();
        std::fs::create_dir_all(fake_home.join("Documents")).unwrap();
        assert!(is_protected_path(Path::new("/etc"), &fake_home));
        assert!(is_protected_path(Path::new("/etc/passwd.bak"), &fake_home));
        assert!(is_protected_path(Path::new("/usr/bin/x"), &fake_home));
        assert!(is_protected_path(&fake_home.join(".ssh"), &fake_home));
        assert!(is_protected_path(
            &fake_home.join(".ssh/id_rsa.bak"),
            &fake_home
        ));
        assert!(is_protected_path(&fake_home, &fake_home));
        assert!(is_protected_path(Path::new("/"), &fake_home));
        assert!(!is_protected_path(
            &fake_home.join("Documents/a.txt"),
            &fake_home
        ));
        assert!(!is_protected_path(
            &fake_home.join(".cache/x.tmp"),
            &fake_home
        ));
        // User-data areas inside system trees stay manageable;
        // the system nodes themselves do not.
        assert!(is_protected_path(Path::new("/dev/null"), &fake_home));
        assert!(is_protected_path(Path::new("/dev/shm"), &fake_home));
        assert!(!is_protected_path(Path::new("/dev/shm/myfile"), &fake_home));
        assert!(!is_protected_path(Path::new("/run/user/1000/myfile"), &fake_home));
        assert!(!is_protected_path(Path::new("/var/tmp/myfile.tmp"), &fake_home));
        assert!(is_protected_path(Path::new("/var/log/x.old"), &fake_home));
        // A symlink in Documents pointing at .ssh: the link itself
        // is manageable, its target is not touched by link ops.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(fake_home.join(".ssh"), fake_home.join("Documents/sshlink"))
                .unwrap();
            assert!(!is_protected_path(
                &fake_home.join("Documents/sshlink"),
                &fake_home
            ));
            // But a real file reached through a symlinked folder
            // into a protected tree is protected.
            std::os::unix::fs::symlink("/etc", fake_home.join("Documents/etclink")).unwrap();
            assert!(is_protected_path(
                &fake_home.join("Documents/etclink/passwd"),
                &fake_home
            ));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trash_info_format_is_freedesktop() {
        let info = trash_info_content("/home/user/내 파일 #1%.txt", 1_700_000_000);
        let mut lines = info.lines();
        assert_eq!(lines.next(), Some("[Trash Info]"));
        let path_line = lines.next().unwrap();
        assert!(path_line.starts_with("Path=/home/user/"), "{path_line}");
        assert!(!path_line.contains(' '), "space must be encoded: {path_line}");
        assert!(path_line.contains("%20"), "{path_line}");
        assert!(path_line.contains("%23"), "# must be encoded: {path_line}");
        assert!(path_line.contains("%25"), "% must be encoded: {path_line}");
        let date_line = lines.next().unwrap();
        let date = date_line.strip_prefix("DeletionDate=").unwrap();
        // YYYY-MM-DDThh:mm:ss, not epoch seconds.
        assert_eq!(date.len(), 19, "{date}");
        assert_eq!(&date[4..5], "-");
        assert_eq!(&date[10..11], "T");
        assert_eq!(&date[13..14], ":");
        assert!(date[..4].parse::<i64>().unwrap() >= 2023);
    }

    #[cfg(unix)]
    #[test]
    fn trash_roundtrip_same_filesystem() {
        let root = temp_root("trash");
        let fake_home = root.join("home");
        std::fs::create_dir_all(fake_home.join("Documents")).unwrap();
        let victim = fake_home.join("Documents/보고서 #2.txt");
        std::fs::write(&victim, "hello").unwrap();
        // XDG_DATA_HOME may point elsewhere in the test env; the
        // home trash under fake_home is used only when it is unset.
        // delete_path_impl takes home_dir explicitly, and
        // home_trash_dir honours XDG_DATA_HOME, so just check the
        // file left and an info file exists wherever it landed.
        delete_path_impl(&victim, false, &fake_home).unwrap();
        assert!(!victim.exists());
        let trash = home_trash_dir(&fake_home);
        let infos: Vec<_> = std::fs::read_dir(trash.join("info"))
            .map(|rd| rd.flatten().collect())
            .unwrap_or_default();
        assert_eq!(infos.len(), 1);
        let text = std::fs::read_to_string(infos[0].path()).unwrap();
        assert!(text.starts_with("[Trash Info]\nPath="), "{text}");
        assert!(text.contains("DeletionDate="), "{text}");
        let path_line = text.lines().nth(1).unwrap();
        assert!(!path_line.contains(' '), "Path must be encoded: {path_line}");
        assert!(path_line.contains("%20%232.txt"), "{path_line}");
        let files: Vec<_> = std::fs::read_dir(trash.join("files"))
            .map(|rd| rd.flatten().collect())
            .unwrap_or_default();
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read_to_string(files[0].path()).unwrap(), "hello");
        let _ = std::fs::remove_dir_all(&root);
        if trash.starts_with(&root) {
            // already removed with root
        } else {
            // XDG trash: clean the two files we created.
            for f in files {
                let _ = std::fs::remove_file(f.path());
            }
            for f in infos {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    #[test]
    fn run_timeout_drains_large_output() {
        // 2 MiB on stdout and 2 MiB on stderr: far beyond the pipe
        // buffer. The old wait-then-read version deadlocked here.
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "head -c 2097152 /dev/zero | tr '\\0' 'a'; head -c 2097152 /dev/zero | tr '\\0' 'b' >&2",
        ]);
        let (ok, stdout, stderr) = run_timeout(cmd, 20).unwrap();
        assert!(ok);
        assert_eq!(stdout.len(), 2_097_152);
        assert_eq!(stderr.len(), 2_097_152);
    }

    #[test]
    fn run_timeout_kills_hung_child() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        let started = std::time::Instant::now();
        let err = run_timeout(cmd, 1).unwrap_err();
        assert_eq!(err, "timeout");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn settings_structure_validation() {
        assert!(validate_settings_json(r#"{"app":"OMA-Tree","settings":{"a":"b"}}"#).is_ok());
        assert!(validate_settings_json("not json").is_err());
        assert!(validate_settings_json(r#"[1,2]"#).is_err());
        assert!(validate_settings_json(r#"{"settings":"nope"}"#).is_err());
        assert!(validate_settings_json(r#"{"app":"x"}"#).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn create_unique_file_skips_broken_symlink() {
        let root = temp_root("unique");
        std::os::unix::fs::symlink(root.join("gone"), root.join("report.csv")).unwrap();
        let (path, mut f) = create_unique_file(&root, "report.csv").unwrap();
        assert!(path.ends_with("report-2.csv"), "{}", path.display());
        f.write_all(b"x").unwrap();
        assert!(!root.join("gone").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn remove_recursive_readonly_tree_and_symlink_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("remove");
        let outside = root.join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        let tree = root.join("tree");
        std::fs::create_dir_all(tree.join("ro")).unwrap();
        std::fs::write(tree.join("ro/f.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("link")).unwrap();
        std::fs::set_permissions(tree.join("ro"), std::fs::Permissions::from_mode(0o500)).unwrap();
        remove_recursive(&tree).unwrap();
        assert!(!tree.exists());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&root);
    }
}

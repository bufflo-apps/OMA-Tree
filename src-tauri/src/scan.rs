//! Folder-size scanning with bounded memory and mount boundaries (v18).
//!
//! Rules:
//!   * Virtual filesystems (/proc, /sys, cgroup, devpts, ...) are never
//!     entered, even when the scan root itself is inside one.
//!   * A scan never crosses into another mount: other disks, NFS, tmpfs,
//!     snap/squashfs and bind mounts found below the root are skipped
//!     without reading a single entry inside them. When the user opens
//!     that mount itself (or a folder inside it) it becomes the root
//!     filesystem and is calculated normally; only nested mounts below
//!     it are skipped.
//!   * Symlinks are never followed. A symlink contributes only its own
//!     link size, so its target is never counted twice.
//!   * Hard links (nlink > 1) are counted once per scan by (dev, ino).
//!   * Unreadable folders and skipped mounts are reported, not hidden.
//!   * Metadata comes from the DirEntry (fstatat-style), never from a
//!     second path lookup for plain files/folders.
//!   * Workers = cores x 2, capped at 16.
//!
//! No Tauri dependency, so it can be unit-tested with plain rustc.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};

pub fn default_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get() * 2)
        .unwrap_or(8)
        .clamp(2, 16)
}

// ------------------------------------------------------------- reporting
#[derive(Clone, Debug, Default)]
pub struct SkippedPath {
    pub path: String,
    /// virtual_fs | nfs | tmpfs | snap | other_mount | bind_mount |
    /// other_filesystem | unreadable | duplicate_root | cycle
    pub reason: String,
    pub fstype: String,
}

const REPORT_CAP: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    pub unreadable: Vec<SkippedPath>,
    pub skipped: Vec<SkippedPath>,
    pub unreadable_count: u64,
    pub skipped_count: u64,
    pub hardlink_duplicates: u64,
    pub symlink_count: u64,
}

impl ScanReport {
    fn add_unreadable(&mut self, path: &Path, fstype: &str) {
        self.unreadable_count += 1;
        if self.unreadable.len() < REPORT_CAP {
            self.unreadable.push(SkippedPath {
                path: path.to_string_lossy().to_string(),
                reason: "unreadable".to_string(),
                fstype: fstype.to_string(),
            });
        }
    }
    fn add_skipped(&mut self, path: &Path, reason: &str, fstype: &str) {
        self.skipped_count += 1;
        if self.skipped.len() < REPORT_CAP {
            self.skipped.push(SkippedPath {
                path: path.to_string_lossy().to_string(),
                reason: reason.to_string(),
                fstype: fstype.to_string(),
            });
        }
    }
}

// ------------------------------------------------------------- records
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecKind {
    File,
    Symlink,
    EmptyDir,
    /// A folder that could not be read (snapshot still lists it).
    UnreadableDir,
    /// A folder that was not entered (other mount / cycle). Snapshot
    /// still lists it with size 0 instead of dropping the folder.
    SkippedDir,
    /// Anything else (fifo, socket, device, metadata error): not
    /// counted, but its parent folder still exists in snapshots.
    Other,
}

#[derive(Clone, Debug)]
pub struct FileRec {
    pub path: String,
    /// Regular file size, or the symlink's own link size.
    pub size: u64,
    pub modified: Option<i64>,
    pub kind: RecKind,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    /// False for the 2nd+ path of a hard link: seen, but not counted.
    pub counted: bool,
    pub broken: bool,
}

impl FileRec {
    pub fn simple(path: String, size: u64, modified: Option<i64>) -> FileRec {
        FileRec {
            path,
            size,
            modified,
            kind: RecKind::File,
            dev: 0,
            ino: 0,
            nlink: 1,
            counted: true,
            broken: false,
        }
    }
    pub fn is_symlink(&self) -> bool {
        self.kind == RecKind::Symlink
    }
}

#[derive(Clone, Debug, Default)]
pub struct DirSizeOutcome {
    pub size: u64,
    pub files: u64,
    pub report: ScanReport,
}

#[derive(Clone, Debug, Default)]
pub struct WalkOutcome {
    /// File + symlink records examined (hard-link duplicates included).
    pub scanned: u64,
    /// Regular files actually counted (hard links once).
    pub counted_files: u64,
    /// Counted file bytes + symlink link bytes.
    pub total_bytes: u64,
    pub report: ScanReport,
}

// ------------------------------------------------------------- mounts
#[derive(Clone, Debug)]
struct Mount {
    point: PathBuf,
    fstype: String,
}

const VIRTUAL_FS: &[&str] = &[
    "proc",
    "sysfs",
    "devtmpfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "pstore",
    "securityfs",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "mqueue",
    "hugetlbfs",
    "binfmt_misc",
    "autofs",
    "rpc_pipefs",
    "nsfs",
    "bpf",
    "efivarfs",
    "selinuxfs",
    "smackfs",
    "ramfs",
];

fn is_virtual_fs(fstype: &str) -> bool {
    VIRTUAL_FS.contains(&fstype)
}

pub(crate) fn unescape_mount(s: &str) -> String {
    // mountinfo/mounts escape space, tab, newline, backslash as octal.
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Only decode when the next three bytes really are octal
        // digits. Slicing s[i+1..i+4] unconditionally panics when a
        // mount point contains a backslash before a multi-byte char.
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            if let Ok(n) = u8::from_str_radix(&s[i + 1..i + 4], 8) {
                out.push(n as char);
                i += 4;
                continue;
            }
        }
        // Copy one UTF-8 char.
        let ch_len = s[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn load_mounts() -> Vec<Mount> {
    let mut mounts = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") {
        for line in text.lines() {
            // id parent major:minor root mountpoint options [tags] - fstype source superopts
            let Some((left, right)) = line.split_once(" - ") else {
                continue;
            };
            let lf: Vec<&str> = left.split_whitespace().collect();
            let rf: Vec<&str> = right.split_whitespace().collect();
            if lf.len() < 5 || rf.is_empty() {
                continue;
            }
            mounts.push(Mount {
                point: PathBuf::from(unescape_mount(lf[4])),
                fstype: rf[0].to_string(),
            });
        }
    }
    if mounts.is_empty() {
        if let Ok(text) = std::fs::read_to_string("/proc/mounts") {
            for line in text.lines() {
                let f: Vec<&str> = line.split_whitespace().collect();
                if f.len() < 3 {
                    continue;
                }
                mounts.push(Mount {
                    point: PathBuf::from(unescape_mount(f[1])),
                    fstype: f[2].to_string(),
                });
            }
        }
    }
    mounts
}

fn skip_reason(path: &Path, fstype: &str) -> &'static str {
    if is_virtual_fs(fstype) {
        "virtual_fs"
    } else if fstype == "nfs" || fstype == "nfs4" {
        "nfs"
    } else if fstype == "tmpfs" {
        "tmpfs"
    } else if fstype == "squashfs"
        || path.starts_with("/snap/")
        || path.starts_with("/var/lib/snapd/snap/")
    {
        "snap"
    } else {
        "other_mount"
    }
}

#[cfg(unix)]
fn meta_dev_ino_nlink(m: &std::fs::Metadata) -> (u64, u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino(), m.nlink())
}
#[cfg(not(unix))]
fn meta_dev_ino_nlink(_m: &std::fs::Metadata) -> (u64, u64, u64) {
    (0, 0, 1)
}

struct RootCtx {
    canonical: PathBuf,
    dev: u64,
    ino: u64,
    fstype: String,
    virtual_root: bool,
    mounts: Arc<Vec<Mount>>,
    mount_points: Arc<HashMap<PathBuf, String>>,
}

impl RootCtx {
    fn new(root: &Path, mounts: Arc<Vec<Mount>>) -> RootCtx {
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| {
            if root.is_absolute() {
                root.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("/"))
                    .join(root)
            }
        });
        let (dev, ino) = std::fs::metadata(&canonical)
            .map(|m| {
                let (dev, ino, _) = meta_dev_ino_nlink(&m);
                (dev, ino)
            })
            .unwrap_or((0, 0));
        // Longest mount point that contains the root = its filesystem.
        let mut best: Option<&Mount> = None;
        for m in mounts.iter() {
            if canonical == m.point || canonical.starts_with(&m.point) {
                // >= so that for stacked mounts on one point the
                // last (topmost, actually visible) mount wins.
                if best
                    .map(|b| m.point.as_os_str().len() >= b.point.as_os_str().len())
                    .unwrap_or(true)
                {
                    best = Some(m);
                }
            }
        }
        let fstype = best.map(|m| m.fstype.clone()).unwrap_or_default();
        let virtual_root = is_virtual_fs(&fstype)
            || canonical.starts_with("/proc")
            || canonical.starts_with("/sys");
        let mount_points: HashMap<PathBuf, String> = mounts
            .iter()
            .map(|m| (m.point.clone(), m.fstype.clone()))
            .collect();
        RootCtx {
            canonical,
            dev,
            ino,
            fstype,
            virtual_root,
            mounts,
            mount_points: Arc::new(mount_points),
        }
    }

    /// Some((reason, fstype)) when `dir` must not be entered.
    fn boundary(&self, dir: &Path, dir_dev: u64) -> Option<(&'static str, String)> {
        if dir == self.canonical {
            return None; // the root itself: user entered this mount
        }
        if let Some(fstype) = self.mount_points.get(dir) {
            return Some((skip_reason(dir, fstype), fstype.clone()));
        }
        if self.dev != 0 && dir_dev != 0 && dir_dev != self.dev {
            // Crossed into another filesystem even if the mount table
            // did not name this exact path (subvolume, overlay, ...).
            let fstype = self
                .mounts
                .iter()
                .filter(|m| dir.starts_with(&m.point))
                .max_by_key(|m| m.point.as_os_str().len())
                .map(|m| m.fstype.clone())
                .unwrap_or_default();
            return Some((skip_reason(dir, &fstype), fstype));
        }
        None
    }
}

/// A symlink is broken only when its target really is not there
/// (or loops). A permission error means the target may well exist
/// behind a folder we cannot enter; calling that "broken" put valid
/// links on the cleanup list.
fn symlink_broken(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(_) => false,
        Err(e) => {
            matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) || matches!(e.raw_os_error(), Some(40) | Some(62)) // ELOOP
        }
    }
}

// ------------------------------------------------------------- pool walk
struct Task {
    idx: usize,
    dir: PathBuf,
    ancestors: Vec<(u64, u64)>,
    ctx: Arc<RootCtx>,
}

struct Pool {
    queue: Mutex<VecDeque<Task>>,
    cond: Condvar,
    active: AtomicUsize,
    cancelled_flag: AtomicBool,
}

impl Pool {
    fn push_many(&self, tasks: Vec<Task>) {
        if tasks.is_empty() {
            return;
        }
        let mut q = self.queue.lock().unwrap();
        q.extend(tasks);
        drop(q);
        self.cond.notify_all();
    }
    fn pop(&self) -> Option<Task> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if self.cancelled_flag.load(AtomicOrdering::Relaxed) {
                return None;
            }
            if let Some(t) = q.pop_front() {
                self.active.fetch_add(1, AtomicOrdering::Relaxed);
                return Some(t);
            }
            if self.active.load(AtomicOrdering::Relaxed) == 0 {
                self.cond.notify_all();
                return None;
            }
            q = self.cond.wait(q).unwrap();
        }
    }
    fn finish_one(&self) {
        self.active.fetch_sub(1, AtomicOrdering::Relaxed);
        self.cond.notify_all();
    }
    fn queue_len(&self) -> usize {
        self.queue.lock().unwrap().len()
    }
}

const QUEUE_CAP: usize = 8192;

struct Shared {
    sizes: Vec<AtomicU64>,
    files: Vec<AtomicU64>,
    scanned: Vec<AtomicU64>,
    reports: Mutex<Vec<ScanReport>>,
    hardlinks: Mutex<HashSet<(u64, u64)>>,
}

impl Shared {
    fn report<F: FnOnce(&mut ScanReport)>(&self, idx: usize, f: F) {
        let mut reports = self.reports.lock().unwrap();
        f(&mut reports[idx]);
    }
}

/// Core parallel walk over one or more roots. `sink` receives record
/// batches (single-root analysis); `on_done` fires per finished root.
fn walk_roots(
    roots: &[PathBuf],
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    sink: Option<&(dyn Fn(Vec<FileRec>) + Sync)>,
    on_done: &(dyn Fn(usize, &DirSizeOutcome) + Sync),
) -> Option<Vec<DirSizeOutcome>> {
    if roots.is_empty() {
        return Some(Vec::new());
    }
    let mounts = Arc::new(load_mounts());
    let shared = Shared {
        sizes: roots.iter().map(|_| AtomicU64::new(0)).collect(),
        files: roots.iter().map(|_| AtomicU64::new(0)).collect(),
        scanned: roots.iter().map(|_| AtomicU64::new(0)).collect(),
        reports: Mutex::new(roots.iter().map(|_| ScanReport::default()).collect()),
        hardlinks: Mutex::new(HashSet::new()),
    };
    // Duplicate roots (same canonical folder, e.g. a symlink row next
    // to its target) are calculated once; the rest report as skipped.
    let mut seen_roots: HashSet<PathBuf> = HashSet::new();
    let mut initial: Vec<Task> = Vec::new();
    let pending: Vec<AtomicUsize> = roots.iter().map(|_| AtomicUsize::new(1)).collect();
    // on_done must fire exactly once per root. A root whose only
    // child is a skipped mount has scanned == 0 and skipped > 0, so
    // without this it was reported by the worker AND again below.
    let notified: Vec<AtomicBool> = roots.iter().map(|_| AtomicBool::new(false)).collect();
    for (idx, root) in roots.iter().enumerate() {
        let ctx = Arc::new(RootCtx::new(root, mounts.clone()));
        if !seen_roots.insert(ctx.canonical.clone()) {
            shared.report(idx, |r| {
                r.add_skipped(&ctx.canonical, "duplicate_root", &ctx.fstype)
            });
            pending[idx].store(0, AtomicOrdering::Relaxed);
            continue;
        }
        if ctx.virtual_root {
            shared.report(idx, |r| {
                r.add_skipped(&ctx.canonical, "virtual_fs", &ctx.fstype)
            });
            pending[idx].store(0, AtomicOrdering::Relaxed);
            continue;
        }
        let ancestors = if ctx.ino != 0 {
            vec![(ctx.dev, ctx.ino)]
        } else {
            Vec::new()
        };
        initial.push(Task {
            idx,
            dir: ctx.canonical.clone(),
            ancestors,
            ctx,
        });
    }
    let pool = Pool {
        queue: Mutex::new(initial.into()),
        cond: Condvar::new(),
        active: AtomicUsize::new(0),
        cancelled_flag: AtomicBool::new(false),
    };
    let workers = workers.clamp(1, 16);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut batch: Vec<FileRec> = Vec::with_capacity(512);
                while let Some(task) = pool.pop() {
                    let idx = task.idx;
                    let ctx = task.ctx.clone();
                    let mut stack: Vec<(PathBuf, Vec<(u64, u64)>)> =
                        vec![(task.dir, task.ancestors)];
                    let mut seen: u64 = 0;
                    while let Some((dir, ancestors)) = stack.pop() {
                        // Check cancellation per folder too, not only
                        // every 1024 entries: a scan of many small
                        // folders otherwise never noticed it.
                        if cancelled() {
                            pool.cancelled_flag.store(true, AtomicOrdering::Relaxed);
                            pool.cond.notify_all();
                            break;
                        }
                        let rd = match std::fs::read_dir(&dir) {
                            Ok(r) => r,
                            Err(_) => {
                                shared.report(idx, |r| r.add_unreadable(&dir, &ctx.fstype));
                                if sink.is_some() {
                                    batch.push(FileRec {
                                        path: dir.to_string_lossy().to_string(),
                                        size: 0,
                                        modified: None,
                                        kind: RecKind::UnreadableDir,
                                        dev: 0,
                                        ino: 0,
                                        nlink: 1,
                                        counted: false,
                                        broken: false,
                                    });
                                }
                                continue;
                            }
                        };
                        let mut any = false;
                        for entry in rd {
                            let entry = match entry {
                                Ok(e) => e,
                                Err(_) => continue,
                            };
                            any = true;
                            seen += 1;
                            if seen % 1024 == 0 && cancelled() {
                                pool.cancelled_flag.store(true, AtomicOrdering::Relaxed);
                                pool.cond.notify_all();
                                break;
                            }
                            let ft = match entry.file_type() {
                                Ok(f) => f,
                                Err(_) => {
                                    if sink.is_some() {
                                        batch.push(FileRec {
                                            path: entry.path().to_string_lossy().to_string(),
                                            size: 0,
                                            modified: None,
                                            kind: RecKind::Other,
                                            dev: 0,
                                            ino: 0,
                                            nlink: 1,
                                            counted: false,
                                            broken: false,
                                        });
                                    }
                                    continue;
                                }
                            };
                            // One metadata read from the entry itself.
                            let meta = match entry.metadata() {
                                Ok(m) => m,
                                Err(_) => {
                                    let p = entry.path();
                                    shared.report(idx, |r| r.add_unreadable(&p, &ctx.fstype));
                                    if sink.is_some() {
                                        batch.push(FileRec {
                                            path: p.to_string_lossy().to_string(),
                                            size: 0,
                                            modified: None,
                                            kind: RecKind::Other,
                                            dev: 0,
                                            ino: 0,
                                            nlink: 1,
                                            counted: false,
                                            broken: false,
                                        });
                                    }
                                    continue;
                                }
                            };
                            let (dev, ino, nlink) = meta_dev_ino_nlink(&meta);
                            let modified = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_secs() as i64);
                            if ft.is_symlink() {
                                // Never follow: link size only, target
                                // counted once via its real path.
                                let path = entry.path();
                                let broken = symlink_broken(&path);
                                shared.scanned[idx].fetch_add(1, AtomicOrdering::Relaxed);
                                shared.sizes[idx].fetch_add(meta.len(), AtomicOrdering::Relaxed);
                                shared.report(idx, |r| r.symlink_count += 1);
                                if sink.is_some() {
                                    batch.push(FileRec {
                                        path: path.to_string_lossy().to_string(),
                                        size: meta.len(),
                                        modified,
                                        kind: RecKind::Symlink,
                                        dev,
                                        ino,
                                        nlink,
                                        counted: true,
                                        broken,
                                    });
                                }
                            } else if ft.is_dir() {
                                let path = entry.path();
                                if let Some((reason, fstype)) = ctx.boundary(&path, dev) {
                                    shared.report(idx, |r| r.add_skipped(&path, reason, &fstype));
                                    if sink.is_some() {
                                        batch.push(FileRec {
                                            path: path.to_string_lossy().to_string(),
                                            size: 0,
                                            modified: None,
                                            kind: RecKind::SkippedDir,
                                            dev,
                                            ino,
                                            nlink,
                                            counted: false,
                                            broken: false,
                                        });
                                    }
                                    continue;
                                }
                                if ancestors.contains(&(dev, ino)) {
                                    shared.report(idx, |r| {
                                        r.add_skipped(&path, "cycle", &ctx.fstype)
                                    });
                                    if sink.is_some() {
                                        batch.push(FileRec {
                                            path: path.to_string_lossy().to_string(),
                                            size: 0,
                                            modified: None,
                                            kind: RecKind::SkippedDir,
                                            dev,
                                            ino,
                                            nlink,
                                            counted: false,
                                            broken: false,
                                        });
                                    }
                                    continue;
                                }
                                let mut child_ancestors = ancestors.clone();
                                child_ancestors.push((dev, ino));
                                stack.push((path, child_ancestors));
                            } else if ft.is_file() {
                                let mut counted = true;
                                if nlink > 1 {
                                    let mut seen_links = shared.hardlinks.lock().unwrap();
                                    if !seen_links.insert((dev, ino)) {
                                        counted = false;
                                        drop(seen_links);
                                        shared.report(idx, |r| r.hardlink_duplicates += 1);
                                    }
                                }
                                shared.scanned[idx].fetch_add(1, AtomicOrdering::Relaxed);
                                if counted {
                                    shared.sizes[idx]
                                        .fetch_add(meta.len(), AtomicOrdering::Relaxed);
                                    shared.files[idx].fetch_add(1, AtomicOrdering::Relaxed);
                                }
                                if sink.is_some() {
                                    batch.push(FileRec {
                                        path: entry.path().to_string_lossy().to_string(),
                                        size: meta.len(),
                                        modified,
                                        kind: RecKind::File,
                                        dev,
                                        ino,
                                        nlink,
                                        counted,
                                        broken: false,
                                    });
                                }
                            } else {
                                // fifo / socket / device: not counted,
                                // but the parent folder must not vanish
                                // from snapshots (fifo-only folder).
                                if sink.is_some() {
                                    batch.push(FileRec {
                                        path: entry.path().to_string_lossy().to_string(),
                                        size: 0,
                                        modified,
                                        kind: RecKind::Other,
                                        dev,
                                        ino,
                                        nlink,
                                        counted: false,
                                        broken: false,
                                    });
                                }
                            }
                            if batch.len() >= 512 {
                                if let Some(s) = sink {
                                    s(std::mem::take(&mut batch));
                                }
                            }
                        }
                        if !any && sink.is_some() && dir != ctx.canonical {
                            batch.push(FileRec {
                                path: dir.to_string_lossy().to_string(),
                                size: 0,
                                modified: None,
                                kind: RecKind::EmptyDir,
                                dev: 0,
                                ino: 0,
                                nlink: 1,
                                counted: false,
                                broken: false,
                            });
                        }
                        if pool.cancelled_flag.load(AtomicOrdering::Relaxed) {
                            break;
                        }
                        if (stack.len() >= 64 && pool.queue_len() < QUEUE_CAP)
                            || (stack.len() >= 4 && pool.queue_len() == 0)
                        {
                            let donate = stack.len() / 2;
                            let drained: Vec<Task> = stack
                                .drain(..donate)
                                .map(|(dir, ancestors)| Task {
                                    idx,
                                    dir,
                                    ancestors,
                                    ctx: ctx.clone(),
                                })
                                .collect();
                            pending[idx].fetch_add(drained.len(), AtomicOrdering::Relaxed);
                            pool.push_many(drained);
                        }
                    }
                    if !batch.is_empty() {
                        if let Some(s) = sink {
                            s(std::mem::take(&mut batch));
                        }
                    }
                    if pending[idx].fetch_sub(1, AtomicOrdering::Relaxed) == 1
                        && !pool.cancelled_flag.load(AtomicOrdering::Relaxed)
                        && !notified[idx].swap(true, AtomicOrdering::Relaxed)
                    {
                        let outcome = DirSizeOutcome {
                            size: shared.sizes[idx].load(AtomicOrdering::Relaxed),
                            files: shared.files[idx].load(AtomicOrdering::Relaxed),
                            report: shared.reports.lock().unwrap()[idx].clone(),
                        };
                        on_done(idx, &outcome);
                    }
                    pool.finish_one();
                    if pool.cancelled_flag.load(AtomicOrdering::Relaxed) {
                        break;
                    }
                }
            });
        }
    });
    if pool.cancelled_flag.load(AtomicOrdering::Relaxed) || cancelled() {
        return None;
    }
    let reports = shared.reports.into_inner().unwrap();
    // Roots skipped before queueing (virtual / duplicate) still report.
    for (idx, report) in reports.iter().enumerate() {
        if pending[idx].load(AtomicOrdering::Relaxed) == 0
            && shared.scanned[idx].load(AtomicOrdering::Relaxed) == 0
            && report.skipped_count > 0
            && !notified[idx].swap(true, AtomicOrdering::Relaxed)
        {
            on_done(
                idx,
                &DirSizeOutcome {
                    size: 0,
                    files: 0,
                    report: report.clone(),
                },
            );
        }
    }
    Some(
        roots
            .iter()
            .enumerate()
            .map(|(i, _)| DirSizeOutcome {
                size: shared.sizes[i].load(AtomicOrdering::Relaxed),
                files: shared.files[i].load(AtomicOrdering::Relaxed),
                report: reports[i].clone(),
            })
            .collect(),
    )
}

/// Total bytes + counted file count under `root`.
/// Returns `None` if cancelled mid-scan.
pub fn dir_size_cancellable(
    root: &Path,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<(u64, u64)> {
    let out = walk_roots(
        std::slice::from_ref(&root.to_path_buf()),
        1,
        cancelled,
        None,
        &|_, _| {},
    )?;
    out.into_iter().next().map(|o| (o.size, o.files))
}

/// Sizes for many roots in parallel. `on_done(idx, outcome)` fires as
/// each root finishes. Returns None if cancelled mid-scan.
pub fn dir_sizes_parallel(
    roots: &[PathBuf],
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    on_done: &(dyn Fn(usize, &DirSizeOutcome) + Sync),
) -> Option<Vec<DirSizeOutcome>> {
    walk_roots(roots, workers, cancelled, None, on_done)
}

/// Walk one root in parallel, handing records to `sink` in batches.
pub fn walk_files_parallel(
    root: &Path,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    sink: &(dyn Fn(Vec<FileRec>) + Sync),
) -> Option<WalkOutcome> {
    let outcomes = walk_roots(
        std::slice::from_ref(&root.to_path_buf()),
        workers,
        cancelled,
        Some(sink),
        &|_, _| {},
    )?;
    let o = outcomes.into_iter().next()?;
    Some(WalkOutcome {
        // scanned is tracked inside walk_roots per root; recompute the
        // public number from counted files + duplicates + symlinks.
        scanned: o.files + o.report.hardlink_duplicates + o.report.symlink_count,
        counted_files: o.files,
        total_bytes: o.size,
        report: o.report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omatree-scan-test-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn counts_files_and_bytes() {
        let root = temp_root("basic");
        fs::write(root.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/b.bin"), vec![0u8; 50]).unwrap();
        fs::write(root.join("sub/c.bin"), vec![0u8; 25]).unwrap();
        assert_eq!(dir_size_cancellable(&root, &|| false), Some((175, 3)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deep_tree_no_recursion_limit() {
        let root = temp_root("deep");
        let mut dir = root.clone();
        for _ in 0..300 {
            dir = dir.join("d");
            fs::create_dir(&dir).unwrap();
        }
        fs::write(dir.join("leaf.bin"), vec![0u8; 7]).unwrap();
        assert_eq!(dir_size_cancellable(&root, &|| false), Some((7, 1)));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_not_followed_link_size_only() {
        let root = temp_root("cycle");
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/f.bin"), vec![0u8; 10]).unwrap();
        std::os::unix::fs::symlink(&root, root.join("sub/loop")).unwrap();
        std::os::unix::fs::symlink(root.join("sub/f.bin"), root.join("link.bin")).unwrap();
        let (size, files) = dir_size_cancellable(&root, &|| false).unwrap();
        // Target counted once (10) + two link sizes; files = real file only.
        let link_bytes = fs::symlink_metadata(root.join("sub/loop")).unwrap().len()
            + fs::symlink_metadata(root.join("link.bin")).unwrap().len();
        assert_eq!((size, files), (10 + link_bytes, 1));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn hardlink_counted_once() {
        let root = temp_root("hardlink");
        fs::write(root.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::hard_link(root.join("a.bin"), root.join("b.bin")).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::hard_link(root.join("a.bin"), root.join("sub/c.bin")).unwrap();
        assert_eq!(dir_size_cancellable(&root, &|| false), Some((100, 1)));
        let out = walk_files_parallel(&root, 4, &|| false, &|_| {}).unwrap();
        assert_eq!(out.report.hardlink_duplicates, 2);
        assert_eq!(out.scanned, 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn virtual_fs_root_skipped() {
        if Path::new("/proc").exists() {
            let out = walk_files_parallel(Path::new("/proc"), 4, &|| false, &|_| {}).unwrap();
            assert_eq!(out.scanned, 0);
            assert_eq!(out.report.skipped_count, 1);
            assert_eq!(out.report.skipped[0].reason, "virtual_fs");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_folder_reported() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("unreadable");
        fs::create_dir(root.join("locked")).unwrap();
        fs::write(root.join("locked/secret.bin"), vec![0u8; 10]).unwrap();
        fs::write(root.join("open.bin"), vec![0u8; 5]).unwrap();
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        // Running as root can still read it; only assert when blocked.
        let blocked = fs::read_dir(root.join("locked")).is_err();
        let out = walk_files_parallel(&root, 4, &|| false, &|_| {}).unwrap();
        if blocked {
            assert_eq!(out.report.unreadable_count, 1);
            assert!(out.report.unreadable[0].path.ends_with("locked"));
            assert_eq!(out.total_bytes, 5);
        }
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mount_boundary_decision() {
        // Synthetic mount table: root on /, child mounts of every kind.
        let mounts = Arc::new(vec![
            Mount {
                point: PathBuf::from("/"),
                fstype: "ext4".into(),
            },
            Mount {
                point: PathBuf::from("/proc"),
                fstype: "proc".into(),
            },
            Mount {
                point: PathBuf::from("/mnt/nfs_share"),
                fstype: "nfs4".into(),
            },
            Mount {
                point: PathBuf::from("/run/user/1000"),
                fstype: "tmpfs".into(),
            },
            Mount {
                point: PathBuf::from("/snap/core/1"),
                fstype: "squashfs".into(),
            },
            Mount {
                point: PathBuf::from("/media/usb"),
                fstype: "exfat".into(),
            },
            Mount {
                point: PathBuf::from("/home"),
                fstype: "ext4".into(),
            },
        ]);
        let root = temp_root("mounts");
        let ctx = RootCtx::new(&root, mounts.clone());
        // /tmp may itself be a mount in the test env; use ctx dev so the
        // exact-mountpoint rule is what decides these.
        for (p, reason) in [
            ("/proc", "virtual_fs"),
            ("/mnt/nfs_share", "nfs"),
            ("/run/user/1000", "tmpfs"),
            ("/snap/core/1", "snap"),
            ("/media/usb", "other_mount"),
            ("/home", "other_mount"),
        ] {
            let got = ctx.boundary(Path::new(p), ctx.dev).unwrap();
            assert_eq!(got.0, reason, "{p}");
        }
        // A plain folder on the root filesystem is entered.
        assert!(ctx.boundary(&root.join("sub"), ctx.dev).is_none());
        // Different device = other filesystem even without a mount entry.
        assert!(ctx.boundary(&root.join("sub"), ctx.dev + 999).is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancellation_aborts() {
        let root = temp_root("cancel");
        for i in 0..3000 {
            fs::write(root.join(format!("f{i}.bin")), b"x").unwrap();
        }
        assert_eq!(dir_size_cancellable(&root, &|| true), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_folder_is_zero_and_reported() {
        let root = temp_root("missing").join("nope");
        assert_eq!(dir_size_cancellable(&root, &|| false), Some((0, 0)));
        let out = walk_files_parallel(&root, 2, &|| false, &|_| {}).unwrap();
        assert_eq!(out.report.unreadable_count, 1);
    }

    #[test]
    fn parallel_sizes_match_single() {
        let root = temp_root("par");
        let mut roots = Vec::new();
        for d in 0..12 {
            let dir = root.join(format!("d{d}"));
            fs::create_dir_all(dir.join("sub")).unwrap();
            for f in 0..40 {
                fs::write(dir.join(format!("f{f}.bin")), vec![0u8; (d + 1) * 10]).unwrap();
                fs::write(dir.join(format!("sub/g{f}.bin")), vec![0u8; 3]).unwrap();
            }
            roots.push(dir);
        }
        let done = Mutex::new(Vec::new());
        let got = dir_sizes_parallel(&roots, 8, &|| false, &|i, o| {
            done.lock().unwrap().push((i, o.size, o.files));
        })
        .unwrap();
        for (i, r) in roots.iter().enumerate() {
            assert_eq!(
                (got[i].size, got[i].files),
                dir_size_cancellable(r, &|| false).unwrap(),
                "root {i}"
            );
        }
        assert_eq!(done.lock().unwrap().len(), roots.len());
        let one = dir_sizes_parallel(&[root.clone()], 8, &|| false, &|_, _| {}).unwrap();
        assert_eq!(
            (one[0].size, one[0].files),
            dir_size_cancellable(&root, &|| false).unwrap()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn duplicate_root_via_symlink_counted_once() {
        let root = temp_root("duproot");
        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("real/f.bin"), vec![0u8; 42]).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let got = dir_sizes_parallel(
            &[root.join("real"), root.join("link")],
            4,
            &|| false,
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((got[0].size, got[0].files), (42, 1));
        assert_eq!((got[1].size, got[1].files), (0, 0));
        assert_eq!(got[1].report.skipped[0].reason, "duplicate_root");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parallel_walk_files_counts_all() {
        let root = temp_root("walk");
        for d in 0..10 {
            let dir = root.join(format!("d{d}"));
            fs::create_dir_all(&dir).unwrap();
            for f in 0..100 {
                fs::write(dir.join(format!("f{f}.bin")), b"xy").unwrap();
            }
        }
        let seen = AtomicU64::new(0);
        let out = walk_files_parallel(&root, 8, &|| false, &|batch| {
            seen.fetch_add(
                batch.iter().filter(|r| r.kind == RecKind::File).count() as u64,
                AtomicOrdering::Relaxed,
            );
        })
        .unwrap();
        assert_eq!(out.scanned, 1000);
        assert_eq!(seen.load(AtomicOrdering::Relaxed), 1000);
        assert!(walk_files_parallel(&root, 8, &|| true, &|_| {}).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn workers_cores_times_two_capped_16() {
        let w = default_workers();
        assert!((2..=16).contains(&w));
    }

    #[test]
    fn unescape_mount_backslash_before_multibyte_no_panic() {
        assert_eq!(unescape_mount("/mnt/a\\040b"), "/mnt/a b");
        assert_eq!(
            unescape_mount("/mnt/a\\\u{d55c}\u{ad6d}"),
            "/mnt/a\\\u{d55c}\u{ad6d}"
        );
        assert_eq!(unescape_mount("/mnt/x\\134y"), "/mnt/x\\y");
    }

    #[test]
    fn stacked_mount_topmost_fstype_wins() {
        let root = temp_root("stacked");
        let mounts = Arc::new(vec![
            Mount {
                point: root.clone(),
                fstype: "proc".into(),
            },
            Mount {
                point: root.clone(),
                fstype: "ext4".into(),
            },
        ]);
        let ctx = RootCtx::new(&root, mounts);
        assert_eq!(ctx.fstype, "ext4");
        assert!(!ctx.virtual_root);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_broken_only_when_target_missing_or_loop() {
        let root = temp_root("broken");
        fs::write(root.join("real.bin"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("real.bin"), root.join("ok")).unwrap();
        std::os::unix::fs::symlink(root.join("gone.bin"), root.join("gone")).unwrap();
        std::os::unix::fs::symlink(root.join("self"), root.join("self")).unwrap();
        assert!(!symlink_broken(&root.join("ok")));
        assert!(symlink_broken(&root.join("gone")));
        assert!(symlink_broken(&root.join("self")));
        // Target behind an unreadable folder: may exist, not broken.
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir(root.join("locked")).unwrap();
        fs::write(root.join("locked/secret.bin"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("locked/secret.bin"), root.join("via-locked"))
            .unwrap();
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::metadata(root.join("via-locked")).is_err() {
            assert!(!symlink_broken(&root.join("via-locked")));
        }
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn on_done_exactly_once_for_only_skipped_child() {
        // /home whose only child is a mount point (container layout):
        // scanned == 0 and skipped > 0 used to report the root twice.
        let mounts = load_mounts();
        let home_entries: Vec<_> = fs::read_dir("/home")
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        if home_entries.len() == 1 && mounts.iter().any(|m| m.point == home_entries[0]) {
            let calls = AtomicUsize::new(0);
            let out = dir_sizes_parallel(&[PathBuf::from("/home")], 4, &|| false, &|_, _| {
                calls.fetch_add(1, AtomicOrdering::Relaxed);
            })
            .unwrap();
            assert_eq!(out[0].report.skipped_count, 1);
            assert_eq!(calls.load(AtomicOrdering::Relaxed), 1);
        }
    }

    #[test]
    fn cancellation_checked_per_folder_not_only_per_1024_entries() {
        let root = temp_root("cancel-small");
        let mut roots = Vec::new();
        for d in 0..50 {
            let dir = root.join(format!("d{d}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("f.bin"), b"x").unwrap();
            roots.push(dir);
        }
        let checks = AtomicUsize::new(0);
        let out = dir_sizes_parallel(
            &roots,
            4,
            &|| {
                checks.fetch_add(1, AtomicOrdering::Relaxed);
                false
            },
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(out.len(), 50);
        assert!(
            checks.load(AtomicOrdering::Relaxed) >= 50,
            "cancel checks: {}",
            checks.load(AtomicOrdering::Relaxed)
        );
        let _ = fs::remove_dir_all(&root);
    }
}

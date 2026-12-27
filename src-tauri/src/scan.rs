//! Folder-size scanning with bounded memory (v15).
//!
//! v14 kept a `HashSet<(dev, ino)>` of *every* directory visited and
//! recursed, so scanning a tree with millions of folders held one hash
//! entry per folder (plus call-stack frames) for the whole scan — and
//! four such scans ran at once, with stale scans from earlier folders
//! never cancelled. This version:
//!   * is iterative (explicit stack, no recursion depth limit),
//!   * only remembers the ancestor chain (O(depth)) to stop bind-mount /
//!     symlink cycles — symlinks are never followed, as before,
//!   * checks a cancellation callback regularly so navigating away
//!     aborts the scan instead of letting it pile up,
//!   * does not allocate a PathBuf for plain files.
//!
//! No Tauri dependency, so it can be unit-tested with plain rustc.

use std::path::{Path, PathBuf};

#[cfg(unix)]
fn dev_ino(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}
#[cfg(not(unix))]
fn dev_ino(_p: &Path) -> Option<(u64, u64)> {
    None
}

enum Frame {
    Enter(PathBuf),
    Exit,
}

/// Total bytes + file count under `root`. Returns `None` if `cancelled`
/// turned true mid-scan (partial numbers are discarded by the caller).
pub fn dir_size_cancellable(root: &Path, cancelled: &dyn Fn() -> bool) -> Option<(u64, u64)> {
    let mut total: u64 = 0;
    let mut files: u64 = 0;
    let mut ancestors: Vec<(u64, u64)> = Vec::new();
    let mut stack: Vec<Frame> = vec![Frame::Enter(root.to_path_buf())];
    let mut seen: u64 = 0;

    while let Some(frame) = stack.pop() {
        let dir = match frame {
            Frame::Exit => {
                ancestors.pop();
                continue;
            }
            Frame::Enter(d) => d,
        };
        if let Some(id) = dev_ino(&dir) {
            if ancestors.contains(&id) {
                continue; // bind-mount cycle back into an ancestor
            }
            ancestors.push(id);
            stack.push(Frame::Exit);
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for entry in rd.flatten() {
            seen += 1;
            if seen % 1024 == 0 && cancelled() {
                return None;
            }
            let ft = match entry.file_type() {
                Ok(f) => f,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(Frame::Enter(entry.path()));
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total = total.saturating_add(m.len());
                    files += 1;
                }
            }
        }
    }
    Some((total, files))
}


// ---------------------------------------------------------------------------
// v16: parallel scanning.
//
// One worker pool walks many roots at once and also splits a single huge
// root across workers: a worker that finds many sub-folders donates half
// of them to the shared queue. The queue is capped, so memory stays
// bounded no matter how wide the tree is; each task carries only its
// ancestor chain (O(depth)) for bind-mount cycle protection, exactly
// like the single-threaded scan above. Symlinks are never followed.
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Condvar, Mutex};

pub fn default_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 16)
}

struct Task {
    idx: usize,
    dir: PathBuf,
    ancestors: Vec<(u64, u64)>,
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
    /// Next task, or None when the queue is empty and nobody is working.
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

/// Walk one task's subtree with a local stack, donating sub-folders to
/// the pool when there are plenty. `visit` is called with batches of
/// (size, files) for plain files, and with each sub-folder that could
/// not be donated it just keeps walking. Returns false if cancelled.
fn walk_task(
    pool: &Pool,
    task: Task,
    cancelled: &(dyn Fn() -> bool + Sync),
    on_files: &(dyn Fn(usize, u64, u64) + Sync),
    on_donate: &(dyn Fn(usize, usize) + Sync),
) -> bool {
    let idx = task.idx;
    let mut stack: Vec<(PathBuf, Vec<(u64, u64)>)> = vec![(task.dir, task.ancestors)];
    let mut seen: u64 = 0;
    let mut batch_size: u64 = 0;
    let mut batch_files: u64 = 0;
    while let Some((dir, ancestors)) = stack.pop() {
        let mut child_ancestors = ancestors;
        if let Some(id) = dev_ino(&dir) {
            if child_ancestors.contains(&id) {
                continue; // bind-mount cycle back into an ancestor
            }
            child_ancestors.push(id);
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for entry in rd.flatten() {
            seen += 1;
            if seen % 1024 == 0 {
                if cancelled() {
                    pool.cancelled_flag.store(true, AtomicOrdering::Relaxed);
                    pool.cond.notify_all();
                    return false;
                }
                if batch_files > 0 {
                    on_files(idx, batch_size, batch_files);
                    batch_size = 0;
                    batch_files = 0;
                }
            }
            let ft = match entry.file_type() {
                Ok(f) => f,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push((entry.path(), child_ancestors.clone()));
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    batch_size = batch_size.saturating_add(m.len());
                    batch_files += 1;
                }
            }
        }
        // Donate half the pending sub-folders so idle workers can help,
        // but only while the shared queue stays bounded.
        if (stack.len() >= 64 && pool.queue_len() < QUEUE_CAP)
            || (stack.len() >= 4 && pool.queue_len() == 0) {
            let donate = stack.len() / 2;
            let drained: Vec<Task> = stack
                .drain(..donate)
                .map(|(dir, ancestors)| Task { idx, dir, ancestors })
                .collect();
            on_donate(idx, drained.len());
            pool.push_many(drained);
        }
    }
    if batch_files > 0 {
        on_files(idx, batch_size, batch_files);
    }
    true
}

/// Sizes for many roots in parallel. `on_done(idx, size, files)` fires
/// as each root finishes (from a worker thread). Returns None if
/// cancelled mid-scan; roots that already reported keep their numbers.
pub fn dir_sizes_parallel(
    roots: &[PathBuf],
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    on_done: &(dyn Fn(usize, u64, u64) + Sync),
) -> Option<Vec<(u64, u64)>> {
    if roots.is_empty() {
        return Some(Vec::new());
    }
    let workers = workers.clamp(1, 32).min(roots.len().max(1) * 4 + 4);
    let sizes: Vec<AtomicU64> = roots.iter().map(|_| AtomicU64::new(0)).collect();
    let files: Vec<AtomicU64> = roots.iter().map(|_| AtomicU64::new(0)).collect();
    let pending: Vec<AtomicUsize> = roots.iter().map(|_| AtomicUsize::new(1)).collect();
    let pool = Pool {
        queue: Mutex::new(
            roots
                .iter()
                .enumerate()
                .map(|(idx, dir)| Task { idx, dir: dir.clone(), ancestors: Vec::new() })
                .collect(),
        ),
        cond: Condvar::new(),
        active: AtomicUsize::new(0),
        cancelled_flag: AtomicBool::new(false),
    };
    let on_files = |idx: usize, size: u64, n: u64| {
        sizes[idx].fetch_add(size, AtomicOrdering::Relaxed);
        files[idx].fetch_add(n, AtomicOrdering::Relaxed);
    };
    let on_donate = |idx: usize, n: usize| {
        pending[idx].fetch_add(n, AtomicOrdering::Relaxed);
    };
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(task) = pool.pop() {
                    let idx = task.idx;
                    walk_task(&pool, task, cancelled, &on_files, &on_donate);
                    if pending[idx].fetch_sub(1, AtomicOrdering::Relaxed) == 1
                        && !pool.cancelled_flag.load(AtomicOrdering::Relaxed)
                    {
                        on_done(
                            idx,
                            sizes[idx].load(AtomicOrdering::Relaxed),
                            files[idx].load(AtomicOrdering::Relaxed),
                        );
                    }
                    pool.finish_one();
                }
            });
        }
    });
    if pool.cancelled_flag.load(AtomicOrdering::Relaxed) || cancelled() {
        return None;
    }
    Some(
        roots
            .iter()
            .enumerate()
            .map(|(i, _)| {
                (
                    sizes[i].load(AtomicOrdering::Relaxed),
                    files[i].load(AtomicOrdering::Relaxed),
                )
            })
            .collect(),
    )
}

/// One file found by a parallel walk.
#[derive(Clone, Debug)]
pub struct FileRec {
    pub path: String,
    pub size: u64,
    pub modified: Option<i64>,
}

/// Walk one root in parallel, handing files to `sink` in batches.
/// Returns the number of files seen, or None if cancelled.
pub fn walk_files_parallel(
    root: &Path,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    sink: &(dyn Fn(Vec<FileRec>) + Sync),
) -> Option<u64> {
    let workers = workers.clamp(1, 32);
    let total = AtomicU64::new(0);
    let pool = Pool {
        queue: Mutex::new(VecDeque::from([Task {
            idx: 0,
            dir: root.to_path_buf(),
            ancestors: Vec::new(),
        }])),
        cond: Condvar::new(),
        active: AtomicUsize::new(0),
        cancelled_flag: AtomicBool::new(false),
    };
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut batch: Vec<FileRec> = Vec::with_capacity(512);
                while let Some(task) = pool.pop() {
                    // Local stack walk of this task, donating like walk_task.
                    let mut stack: Vec<(PathBuf, Vec<(u64, u64)>)> =
                        vec![(task.dir, task.ancestors)];
                    let mut seen: u64 = 0;
                    while let Some((dir, ancestors)) = stack.pop() {
                        let mut child_ancestors = ancestors;
                        if let Some(id) = dev_ino(&dir) {
                            if child_ancestors.contains(&id) {
                                continue;
                            }
                            child_ancestors.push(id);
                        }
                        let rd = match std::fs::read_dir(&dir) {
                            Ok(r) => r,
                            Err(_) => continue,
                        };
                        for entry in rd.flatten() {
                            seen += 1;
                            if seen % 1024 == 0 && cancelled() {
                                pool.cancelled_flag.store(true, AtomicOrdering::Relaxed);
                                pool.cond.notify_all();
                                break;
                            }
                            let ft = match entry.file_type() {
                                Ok(f) => f,
                                Err(_) => continue,
                            };
                            if ft.is_symlink() {
                                continue;
                            }
                            if ft.is_dir() {
                                stack.push((entry.path(), child_ancestors.clone()));
                            } else if ft.is_file() {
                                if let Ok(m) = entry.metadata() {
                                    let modified = m
                                        .modified()
                                        .ok()
                                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                        .map(|d| d.as_secs() as i64);
                                    batch.push(FileRec {
                                        path: entry.path().to_string_lossy().to_string(),
                                        size: m.len(),
                                        modified,
                                    });
                                    if batch.len() >= 512 {
                                        total.fetch_add(batch.len() as u64, AtomicOrdering::Relaxed);
                                        sink(std::mem::take(&mut batch));
                                    }
                                }
                            }
                        }
                        if pool.cancelled_flag.load(AtomicOrdering::Relaxed) {
                            break;
                        }
                        if (stack.len() >= 64 && pool.queue_len() < QUEUE_CAP)
            || (stack.len() >= 4 && pool.queue_len() == 0) {
                            let donate = stack.len() / 2;
                            let drained: Vec<Task> = stack
                                .drain(..donate)
                                .map(|(dir, ancestors)| Task { idx: 0, dir, ancestors })
                                .collect();
                            pool.push_many(drained);
                        }
                    }
                    pool.finish_one();
                    if pool.cancelled_flag.load(AtomicOrdering::Relaxed) {
                        break;
                    }
                }
                if !batch.is_empty() {
                    total.fetch_add(batch.len() as u64, AtomicOrdering::Relaxed);
                    sink(batch);
                }
            });
        }
    });
    if pool.cancelled_flag.load(AtomicOrdering::Relaxed) || cancelled() {
        return None;
    }
    Some(total.load(AtomicOrdering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omatree-scan-test-{}-{}",
            std::process::id(),
            tag
        ));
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
        assert_eq!(
            dir_size_cancellable(&root, &|| false),
            Some((175, 3))
        );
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
    fn symlink_cycle_not_followed() {
        let root = temp_root("cycle");
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/f.bin"), vec![0u8; 10]).unwrap();
        std::os::unix::fs::symlink(&root, root.join("sub/loop")).unwrap();
        assert_eq!(dir_size_cancellable(&root, &|| false), Some((10, 1)));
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
    fn missing_folder_is_zero() {
        let root = temp_root("missing").join("nope");
        assert_eq!(dir_size_cancellable(&root, &|| false), Some((0, 0)));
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
        let done = std::sync::Mutex::new(Vec::new());
        let got = dir_sizes_parallel(&roots, 8, &|| false, &|i, size, files| {
            done.lock().unwrap().push((i, size, files));
        }).unwrap();
        for (i, r) in roots.iter().enumerate() {
            assert_eq!(got[i], dir_size_cancellable(r, &|| false).unwrap(), "root {i}");
        }
        assert_eq!(done.lock().unwrap().len(), roots.len());
        // One huge root split across workers gives the same answer.
        let one = dir_sizes_parallel(&[root.clone()], 8, &|| false, &|_, _, _| {}).unwrap();
        assert_eq!(one[0], dir_size_cancellable(&root, &|| false).unwrap());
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
        let seen = std::sync::atomic::AtomicU64::new(0);
        let total = walk_files_parallel(&root, 8, &|| false, &|batch| {
            seen.fetch_add(batch.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }).unwrap();
        assert_eq!(total, 1000);
        assert_eq!(seen.load(std::sync::atomic::Ordering::Relaxed), 1000);
        assert_eq!(walk_files_parallel(&root, 8, &|| true, &|_| {}), None);
        let _ = fs::remove_dir_all(&root);
    }
}

mod analyze;
mod core_ops;
mod extras;
mod scan;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::Emitter;

#[derive(Serialize, Clone)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    /// File size only. Directories are null until dir_size is asked for (lazy).
    pub size: Option<u64>,
    pub modified: Option<i64>,
}

#[derive(Serialize)]
pub struct ListResult {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct SkippedOut {
    pub path: String,
    pub reason: String,
    pub fstype: String,
}

/// v18: unreadable folders + skipped mounts travel with every result
/// so the screen can show them instead of silently under-counting.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct ScanReportOut {
    pub unreadable: Vec<SkippedOut>,
    pub skipped_mounts: Vec<SkippedOut>,
    pub unreadable_count: u64,
    pub skipped_count: u64,
    pub hardlink_duplicates: u64,
    pub symlink_count: u64,
}

fn report_out(r: &scan::ScanReport) -> ScanReportOut {
    let conv = |v: &[scan::SkippedPath]| {
        v.iter()
            .map(|x| SkippedOut {
                path: x.path.clone(),
                reason: x.reason.clone(),
                fstype: x.fstype.clone(),
            })
            .collect()
    };
    ScanReportOut {
        unreadable: conv(&r.unreadable),
        skipped_mounts: conv(&r.skipped),
        unreadable_count: r.unreadable_count,
        skipped_count: r.skipped_count,
        hardlink_duplicates: r.hardlink_duplicates,
        symlink_count: r.symlink_count,
    }
}

#[derive(Serialize)]
pub struct SizeResult {
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub report: ScanReportOut,
}

fn home() -> PathBuf {
    core_ops::home()
}

fn expand(p: &str) -> PathBuf {
    core_ops::expand(p)
}

/// Protected paths ("/", home itself, system trees like /etc and
/// credential stores like ~/.ssh) can be opened/bookmarked, but
/// never renamed, moved, deleted, or offered as cleanup
/// candidates. Enforced in core_ops, not only in the frontend.
fn is_protected(p: &Path) -> bool {
    core_ops::is_protected(p)
}

/// True when something is at `p`, including a broken symlink.
fn path_taken(p: &Path) -> bool {
    core_ops::path_taken(p)
}

fn entry_of(e: &std::fs::DirEntry) -> Option<Entry> {
    let ft = e.file_type().ok()?;
    let meta = e.metadata().ok(); // lstat: the link itself, not target
    let modified = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    let path = e.path();
    // v18 bug fix: symlink files showed an empty size. Show the target
    // size for a link to a file, the link's own size when broken, and
    // keep folder links lazy (size comes from the folder scan, which
    // counts the target once even if it is also listed directly).
    let (is_dir, size) = if ft.is_symlink() {
        match std::fs::metadata(&path) {
            Ok(target) if target.is_dir() => (true, None),
            Ok(target) => (false, Some(target.len())),
            Err(_) => (false, meta.as_ref().map(|m| m.len())),
        }
    } else if ft.is_dir() {
        (true, None)
    } else if ft.is_file() {
        (false, meta.as_ref().map(|m| m.len()))
    } else {
        (false, meta.as_ref().map(|m| m.len()))
    };
    Some(Entry {
        name: e.file_name().to_string_lossy().to_string(),
        is_dir,
        path: path.to_string_lossy().to_string(),
        is_symlink: ft.is_symlink(),
        size,
        modified,
    })
}

/// Case-insensitive name compare without allocating two lowercase
/// Strings per comparison (the old sort allocated O(n log n) strings).
fn cmp_name(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().flat_map(|c| c.to_lowercase());
    let mut bi = b.chars().flat_map(|c| c.to_lowercase());
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x != y => return x.cmp(&y),
            _ => {}
        }
    }
}

/// v16: metadata for huge folders is read in parallel chunks; small
/// folders stay on the calling thread (no spawn overhead).
fn entries_parallel(raw: Vec<std::fs::DirEntry>) -> Vec<Entry> {
    if raw.len() < 2000 {
        return raw.iter().filter_map(entry_of).collect();
    }
    let workers = scan::default_workers();
    let chunk = raw.len().div_ceil(workers);
    let parts: Vec<&[std::fs::DirEntry]> = raw.chunks(chunk).collect();
    let mut out: Vec<Entry> = Vec::with_capacity(raw.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = parts
            .iter()
            .map(|part| scope.spawn(move || part.iter().filter_map(entry_of).collect::<Vec<_>>()))
            .collect();
        for h in handles {
            if let Ok(mut v) = h.join() {
                out.append(&mut v);
            }
        }
    });
    out
}

/// Immediate children only. No recursion, no folder sizes: this is the fast path
/// that makes startup and navigation instant even on huge disks.
#[tauri::command]
async fn list_dir(path: String) -> Result<ListResult, String> {
    // spawn_blocking: a synchronous Tauri command runs on the main
    // thread and freezes the window on a slow/huge folder.
    tauri::async_runtime::spawn_blocking(move || list_dir_impl(path))
        .await
        .map_err(|e| e.to_string())?
}

fn list_dir_impl(path: String) -> Result<ListResult, String> {
    let root = expand(&path);
    if !root.is_dir() {
        return Err(format!("Not a folder: {}", root.display()));
    }
    let raw: Vec<std::fs::DirEntry> = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let mut entries: Vec<Entry> = entries_parallel(raw);
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| cmp_name(&a.name, &b.name))
    });
    Ok(ListResult {
        parent: root.parent().map(|p| p.to_string_lossy().to_string()),
        path: root.to_string_lossy().to_string(),
        entries,
    })
}

/// Sub-folders only, for the left tree. Lazy: called when a node is expanded.
#[tauri::command]
async fn list_subdirs(path: String) -> Result<Vec<Entry>, String> {
    tauri::async_runtime::spawn_blocking(move || list_subdirs_impl(path))
        .await
        .map_err(|e| e.to_string())?
}

fn list_subdirs_impl(path: String) -> Result<Vec<Entry>, String> {
    let root = expand(&path);
    let raw: Vec<std::fs::DirEntry> = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let mut dirs: Vec<Entry> = entries_parallel(raw)
        .into_iter()
        .filter(|e| e.is_dir)
        .collect();
    dirs.sort_by(|a, b| cmp_name(&a.name, &b.name));
    Ok(dirs)
}

/// Scan epoch: the frontend bumps it on every navigation. Scans started
/// for an older epoch abort instead of piling up in the blocking pool
/// (v14 let every stale scan run to completion, 4 more per navigation).
static SCAN_EPOCH: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
fn cancel_scans(epoch: u64) {
    SCAN_EPOCH.fetch_max(epoch, Ordering::Relaxed);
}

/// Size of ONE folder, on a blocking thread so the window never freezes.
/// The frontend asks per visible folder, a few at a time, and fills rows in.
/// Bounded memory: see scan.rs (iterative, ancestor chain only).
#[tauri::command]
async fn dir_size(path: String, epoch: Option<u64>) -> Result<SizeResult, String> {
    let root = expand(&path);
    let epoch = epoch.unwrap_or(0);
    if epoch != 0 && epoch < SCAN_EPOCH.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let p = root.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        scan::dir_sizes_parallel(
            std::slice::from_ref(&p),
            scan::default_workers(),
            &|| epoch != 0 && epoch < SCAN_EPOCH.load(Ordering::Relaxed),
            &|_, _| {},
        )
        .and_then(|v| v.into_iter().next())
    })
    .await
    .map_err(|e| e.to_string())?;
    let o = result.ok_or_else(|| "cancelled".to_string())?;
    Ok(SizeResult {
        path: root.to_string_lossy().to_string(),
        size: o.size,
        files: o.files,
        report: report_out(&o.report),
    })
}

#[derive(Serialize, Clone)]
pub struct Disk {
    pub mount: String,
    pub device: String,
    pub fstype: String,
    pub total: u64,
    pub used: u64,
    /// Space available to this user (statvfs f_bavail), not just unallocated.
    pub free: u64,
    /// v20: reserved blocks (f_bfree - f_bavail). `used` = total - free
    /// includes this, so the list reconciliation shows it as its own row.
    pub reserved: u64,
}

fn statvfs_of(path: &str) -> Option<(u64, u64, u64)> {
    // Returns (total bytes, available bytes, reserved bytes).
    let c = std::ffi::CString::new(path).ok()?;
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        let frsize = if st.f_frsize > 0 {
            st.f_frsize
        } else {
            st.f_bsize
        };
        let total = (st.f_blocks as u128 * frsize as u128).min(u64::MAX as u128) as u64;
        let free = (st.f_bavail as u128 * frsize as u128).min(u64::MAX as u128) as u64;
        let unalloc = (st.f_bfree as u128 * frsize as u128).min(u64::MAX as u128) as u64;
        Some((total, free, unalloc.saturating_sub(free)))
    }
}

/// Real disks only: total / used / free per mount, from /proc/mounts +
/// statvfs. Cheap (no scanning), so the frontend can refresh it on every
/// navigation and after delete/move. Pseudo filesystems, snaps and
/// duplicate bind/subvolume mounts of the same device are filtered out.
#[tauri::command]
async fn disks() -> Vec<Disk> {
    tauri::async_runtime::spawn_blocking(disks_impl)
        .await
        .unwrap_or_default()
}

fn disks_impl() -> Vec<Disk> {
    const KEEP: &[&str] = &[
        "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "zfs", "ntfs", "ntfs3", "exfat", "vfat",
        "msdos", "hfsplus", "apfs", "nfs", "nfs4", "cifs", "smb3", "fuseblk", "bcachefs",
    ];
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut by_device: std::collections::HashMap<String, Disk> = std::collections::HashMap::new();
    for line in mounts.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 {
            continue;
        }
        let (device, fstype) = (f[0], f[2]);
        if !KEEP.contains(&fstype) {
            continue;
        }
        // /proc/mounts escapes spaces etc. as octal (\040).
        let mount = scan::unescape_mount(f[1]);
        if mount.starts_with("/snap/") || mount.starts_with("/var/lib/docker") {
            continue;
        }
        let Some((total, free, reserved)) = statvfs_of(&mount) else {
            continue;
        };
        if total == 0 {
            continue;
        }
        let disk = Disk {
            mount,
            device: device.to_string(),
            fstype: fstype.to_string(),
            total,
            used: total.saturating_sub(free),
            free,
            reserved,
        };
        // Same device mounted several times (bind, btrfs subvolumes):
        // keep the shortest mount point, "/" wins.
        match by_device.get(device) {
            Some(old) if old.mount.len() <= disk.mount.len() => {}
            _ => {
                by_device.insert(device.to_string(), disk);
            }
        }
    }
    let mut out: Vec<Disk> = by_device.into_values().collect();
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out
}

#[tauri::command]
fn home_path() -> String {
    home().to_string_lossy().to_string()
}

#[tauri::command]
async fn places() -> Vec<Entry> {
    tauri::async_runtime::spawn_blocking(places_impl)
        .await
        .unwrap_or_default()
}

fn places_impl() -> Vec<Entry> {
    let mut out = Vec::new();
    let mut push = |name: &str, p: PathBuf| {
        if p.is_dir() {
            out.push(Entry {
                name: name.to_string(),
                path: p.to_string_lossy().to_string(),
                is_dir: true,
                is_symlink: false,
                size: None,
                modified: None,
            });
        }
    };
    push("Home", home());
    for (n, d) in [
        ("Desktop", "Desktop"),
        ("Documents", "Documents"),
        ("Downloads", "Downloads"),
        ("Music", "Music"),
        ("Pictures", "Pictures"),
        ("Videos", "Videos"),
    ] {
        push(n, home().join(d));
    }
    push("/", PathBuf::from("/"));
    push("/mnt", PathBuf::from("/mnt"));
    push("/media", PathBuf::from("/media"));
    out
}

#[tauri::command]
async fn create_dir(parent: String, name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || create_dir_impl(parent, name))
        .await
        .map_err(|e| e.to_string())?
}

fn create_dir_impl(parent: String, name: String) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\0') || name == "." || name == ".." {
        return Err("Invalid folder name".into());
    }
    let dest = expand(&parent).join(name);
    if path_taken(&dest) {
        return Err(format!("Already exists: {}", dest.display()));
    }
    std::fs::create_dir(&dest).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
async fn rename_path(path: String, new_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = expand(&path);
        core_ops::rename_checked(&src, &new_name)
            .map(|d| d.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Move one item into a destination folder. Same-filesystem
/// rename first; only a real cross-filesystem error falls back to
/// copy-then-delete (preserving mode/times/special files, partial
/// copy removed, source kept on failure). Never overwrites, never
/// moves a folder into itself — including through a symlinked
/// destination. See core_ops::move_into.
#[tauri::command]
async fn move_path(src: String, dest_dir: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = expand(&src);
        let dest_dir = expand(&dest_dir);
        core_ops::move_into(&src, &dest_dir).map(|d| d.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Delete = move to the desktop Trash (freedesktop spec, see
/// core_ops::delete_path_impl) so it can be restored from the file
/// manager. Permanent only when asked explicitly.
#[tauri::command]
async fn delete_path(path: String, permanent: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = expand(&path);
        core_ops::delete_path_impl(&src, permanent, &home())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn open_path(path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        std::process::Command::new("xdg-open")
            .arg(expand(&path))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("xdg-open failed: {e}"))?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------------------
// v16: parallel batch sizes + disk cache + analysis + export.
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
pub struct SizeEvent {
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub epoch: u64,
    pub cached: bool,
    pub report: ScanReportOut,
}

#[derive(Serialize, Deserialize, Clone)]
struct CacheEntry {
    size: u64,
    files: u64,
    at: i64,
    #[serde(default)]
    unreadable_count: u64,
    #[serde(default)]
    skipped_count: u64,
}

const SIZE_CACHE_FILE_MAX: usize = 5000;

fn size_cache_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".cache"));
    base.join("oma-tree").join("size-cache.json")
}

fn size_cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let path = size_cache_path();
        let map = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<HashMap<String, CacheEntry>>(&text) {
                Ok(map) => map,
                Err(_) => {
                    // A corrupt cache file must not be silently
                    // overwritten with defaults on the next save:
                    // move it aside first so it can be inspected.
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let mut aside = path.with_extension(format!("json.corrupt-{stamp}"));
                    let mut n = 1;
                    while path_taken(&aside) {
                        n += 1;
                        aside = path.with_extension(format!("json.corrupt-{stamp}-{n}"));
                    }
                    if std::fs::rename(&path, &aside).is_err() {
                        // Could not move it aside: remember not to
                        // overwrite it in save_size_cache.
                        SIZE_CACHE_LOAD_FAILED.store(true, Ordering::Relaxed);
                    }
                    HashMap::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(_) => {
                SIZE_CACHE_LOAD_FAILED.store(true, Ordering::Relaxed);
                HashMap::new()
            }
        };
        Mutex::new(map)
    })
}

static SIZE_CACHE_LOAD_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn save_size_cache() {
    if SIZE_CACHE_LOAD_FAILED.load(Ordering::Relaxed) {
        return; // never overwrite a cache file we could not read
    }
    let path = size_cache_path();
    let text = {
        let mut map = size_cache().lock().unwrap();
        if map.len() > SIZE_CACHE_FILE_MAX {
            // Keep the newest entries only.
            let mut entries: Vec<(String, CacheEntry)> = map.drain().collect();
            entries.sort_by_key(|(_, e)| std::cmp::Reverse(e.at));
            entries.truncate(SIZE_CACHE_FILE_MAX);
            *map = entries.into_iter().collect();
        }
        match serde_json::to_string(&*map) {
            Ok(t) => t,
            Err(_) => return,
        }
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Unique temp name + rename: two saves at once cannot tear the
    // file, and a crash leaves the old cache intact.
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if std::fs::write(&tmp, text).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Instant placeholder sizes from the disk cache (previous sessions).
/// The frontend shows these at once, then the fresh parallel scan
/// replaces them — stale numbers never survive a completed scan.
#[tauri::command]
async fn cached_sizes(paths: Vec<String>) -> Vec<SizeResult> {
    tauri::async_runtime::spawn_blocking(move || cached_sizes_impl(paths))
        .await
        .unwrap_or_default()
}

fn cached_sizes_impl(paths: Vec<String>) -> Vec<SizeResult> {
    let map = size_cache().lock().unwrap();
    paths
        .iter()
        .filter_map(|p| {
            map.get(p).map(|e| SizeResult {
                path: p.clone(),
                size: e.size,
                files: e.files,
                report: ScanReportOut {
                    unreadable_count: e.unreadable_count,
                    skipped_count: e.skipped_count,
                    ..Default::default()
                },
            })
        })
        .collect()
}

/// All visible folders in ONE parallel scan. Each finished folder is
/// emitted as a "dir-size" event so rows fill in as they complete;
/// the full result list is also returned.
#[tauri::command]
async fn dir_sizes(
    app: tauri::AppHandle,
    paths: Vec<String>,
    epoch: Option<u64>,
) -> Result<Vec<SizeResult>, String> {
    let epoch = epoch.unwrap_or(0);
    if epoch != 0 && epoch < SCAN_EPOCH.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let roots: Vec<PathBuf> = paths.iter().map(|p| expand(p)).collect();
    let app2 = app.clone();
    let roots2 = roots.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        scan::dir_sizes_parallel(
            &roots2,
            scan::default_workers(),
            &|| epoch != 0 && epoch < SCAN_EPOCH.load(Ordering::Relaxed),
            &|idx, outcome| {
                let _ = app2.emit(
                    "dir-size",
                    SizeEvent {
                        path: roots2[idx].to_string_lossy().to_string(),
                        size: outcome.size,
                        files: outcome.files,
                        epoch,
                        cached: false,
                        report: report_out(&outcome.report),
                    },
                );
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let sizes = result.ok_or_else(|| "cancelled".to_string())?;
    let out: Vec<SizeResult> = roots
        .iter()
        .zip(&sizes)
        .map(|(p, o)| SizeResult {
            path: p.to_string_lossy().to_string(),
            size: o.size,
            files: o.files,
            report: report_out(&o.report),
        })
        .collect();
    {
        let mut map = size_cache().lock().unwrap();
        let at = now_secs();
        for r in &out {
            map.insert(
                r.path.clone(),
                CacheEntry {
                    size: r.size,
                    files: r.files,
                    at,
                    unreadable_count: r.report.unreadable_count,
                    skipped_count: r.report.skipped_count,
                },
            );
        }
    }
    save_size_cache();
    Ok(out)
}

static ANALYSIS_EPOCH: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
fn cancel_analysis(epoch: u64) {
    ANALYSIS_EPOCH.fetch_max(epoch, Ordering::Relaxed);
}

#[derive(Serialize, Clone)]
pub struct AnalysisProgress {
    pub phase: u32,
    pub done: u64,
    pub total: u64,
    pub epoch: u64,
}

#[derive(Serialize)]
pub struct LargestOut {
    pub files: Vec<Entry>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub report: ScanReportOut,
}

#[tauri::command]
async fn largest_files(
    app: tauri::AppHandle,
    path: String,
    limit: Option<usize>,
    min_size: Option<u64>,
    epoch: Option<u64>,
) -> Result<LargestOut, String> {
    let root = expand(&path);
    let epoch = epoch.unwrap_or(0);
    let limit = limit.unwrap_or(200);
    let min_size = min_size.unwrap_or(0);
    let result = tauri::async_runtime::spawn_blocking(move || {
        let last = std::sync::atomic::AtomicU64::new(0);
        analyze::largest_files(
            &root,
            limit,
            min_size,
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &|done| {
                if done - last.load(Ordering::Relaxed) >= 50_000 {
                    last.store(done, Ordering::Relaxed);
                    let _ = app.emit(
                        "analysis-progress",
                        AnalysisProgress {
                            phase: 0,
                            done,
                            total: 0,
                            epoch,
                        },
                    );
                }
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    Ok(LargestOut {
        files: r
            .files
            .into_iter()
            .map(|f| Entry {
                name: Path::new(&f.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| f.path.clone()),
                is_symlink: f.is_symlink(),
                path: f.path,
                is_dir: false,
                size: Some(f.size),
                modified: f.modified,
            })
            .collect(),
        scanned: r.scanned,
        total_bytes: r.total_bytes,
        report: report_out(&r.report),
    })
}

#[derive(Serialize)]
pub struct DupGroupOut {
    pub size: u64,
    pub hash: String,
    pub files: Vec<String>,
    pub wasted: u64,
}

#[derive(Serialize)]
pub struct DupOut {
    pub groups: Vec<DupGroupOut>,
    pub scanned: u64,
    pub candidates: u64,
    pub wasted_total: u64,
    pub truncated: bool,
    pub report: ScanReportOut,
}

#[tauri::command]
async fn find_duplicates(
    app: tauri::AppHandle,
    path: String,
    min_size: Option<u64>,
    epoch: Option<u64>,
) -> Result<DupOut, String> {
    let root = expand(&path);
    let epoch = epoch.unwrap_or(0);
    let min_size = min_size.unwrap_or(1);
    let result = tauri::async_runtime::spawn_blocking(move || {
        analyze::find_duplicates(
            &root,
            min_size,
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &|phase, done, total| {
                let _ = app.emit(
                    "analysis-progress",
                    AnalysisProgress {
                        phase,
                        done,
                        total,
                        epoch,
                    },
                );
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    Ok(DupOut {
        groups: r
            .groups
            .into_iter()
            .map(|g| DupGroupOut {
                size: g.size,
                hash: g.hash,
                files: g.files,
                wasted: g.wasted,
            })
            .collect(),
        scanned: r.scanned,
        candidates: r.candidates,
        wasted_total: r.wasted_total,
        truncated: r.truncated,
        report: report_out(&r.report),
    })
}

/// Write an export (CSV/JSON/HTML built by the frontend) into
/// ~/Downloads, never overwriting: a number is appended instead.
/// Returns the full path written.
#[tauri::command]
async fn export_file(name: String, content: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || export_file_impl(name, content))
        .await
        .map_err(|e| e.to_string())?
}

fn export_file_impl(name: String, content: String) -> Result<String, String> {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_start_matches('.').to_string();
    if safe.is_empty() {
        return Err("Invalid export name".into());
    }
    let dir = home().join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // O_EXCL creation: a broken symlink at the candidate name is
    // taken, never followed, and there is no check-then-write race.
    let (dest, mut file) = core_ops::create_unique_file(&dir, &safe)?;
    use std::io::Write;
    file.write_all(content.as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}

// ---------------------------------------------------------------------------
// v17/v18: type statistics, oldest files, cleanup, scan snapshots.
// ---------------------------------------------------------------------------

fn analysis_progress(app: &tauri::AppHandle, epoch: u64) -> impl Fn(u64) + Sync {
    let app = app.clone();
    let last = AtomicU64::new(0);
    move |batch: u64| {
        let done = last.fetch_add(batch, Ordering::Relaxed) + batch;
        if done % 50_000 < batch.max(1) {
            let _ = app.emit(
                "analysis-progress",
                AnalysisProgress {
                    phase: 0,
                    done,
                    total: 0,
                    epoch,
                },
            );
        }
    }
}

#[derive(Serialize)]
pub struct TypeStatOut {
    pub ext: String,
    pub category: String,
    pub count: u64,
    pub size: u64,
}

#[derive(Serialize)]
pub struct TypeStatsOut {
    pub types: Vec<TypeStatOut>,
    pub categories: Vec<TypeStatOut>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub report: ScanReportOut,
}

#[tauri::command]
async fn type_stats(
    app: tauri::AppHandle,
    path: String,
    epoch: Option<u64>,
) -> Result<TypeStatsOut, String> {
    let root = expand(&path);
    let epoch = epoch.unwrap_or(0);
    let progress = analysis_progress(&app, epoch);
    let result = tauri::async_runtime::spawn_blocking(move || {
        analyze::type_stats(
            &root,
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &progress,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    let conv = |v: Vec<analyze::TypeStat>| {
        v.into_iter()
            .map(|t| TypeStatOut {
                ext: t.ext,
                category: t.category,
                count: t.count,
                size: t.size,
            })
            .collect()
    };
    Ok(TypeStatsOut {
        types: conv(r.types),
        categories: conv(r.categories),
        scanned: r.scanned,
        total_bytes: r.total_bytes,
        report: report_out(&r.report),
    })
}

#[derive(Serialize)]
pub struct AgeBucketOut {
    pub key: String,
    pub count: u64,
    pub size: u64,
}

#[derive(Serialize)]
pub struct OldestOut {
    pub files: Vec<Entry>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub buckets: Vec<AgeBucketOut>,
    pub report: ScanReportOut,
}

#[tauri::command]
async fn oldest_files(
    app: tauri::AppHandle,
    path: String,
    limit: Option<usize>,
    min_age_days: Option<i64>,
    epoch: Option<u64>,
) -> Result<OldestOut, String> {
    let root = expand(&path);
    let epoch = epoch.unwrap_or(0);
    let limit = limit.unwrap_or(200);
    let min_age_days = min_age_days.unwrap_or(0);
    let progress = analysis_progress(&app, epoch);
    let result = tauri::async_runtime::spawn_blocking(move || {
        analyze::oldest_files(
            &root,
            limit,
            min_age_days,
            now_secs(),
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &progress,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    Ok(OldestOut {
        files: r
            .files
            .into_iter()
            .map(|f| Entry {
                name: Path::new(&f.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| f.path.clone()),
                is_symlink: f.is_symlink(),
                path: f.path,
                is_dir: false,
                size: Some(f.size),
                modified: f.modified,
            })
            .collect(),
        scanned: r.scanned,
        total_bytes: r.total_bytes,
        report: report_out(&r.report),
        buckets: r
            .buckets
            .into_iter()
            .map(|b| AgeBucketOut {
                key: b.key,
                count: b.count,
                size: b.size,
            })
            .collect(),
    })
}

#[derive(Serialize)]
pub struct CleanupItemOut {
    pub path: String,
    pub size: u64,
    pub kind: String,
}

#[derive(Serialize)]
pub struct CleanupSummaryOut {
    pub kind: String,
    pub count: u64,
    pub size: u64,
}

#[derive(Serialize)]
pub struct CleanupOut {
    pub items: Vec<CleanupItemOut>,
    pub summary: Vec<CleanupSummaryOut>,
    pub scanned: u64,
    pub truncated: bool,
    pub protected_excluded: u64,
    pub report: ScanReportOut,
}

#[tauri::command]
async fn cleanup_scan(
    app: tauri::AppHandle,
    path: String,
    epoch: Option<u64>,
) -> Result<CleanupOut, String> {
    let root = expand(&path);
    let epoch = epoch.unwrap_or(0);
    let progress = analysis_progress(&app, epoch);
    let result = tauri::async_runtime::spawn_blocking(move || {
        analyze::cleanup_scan(
            &root,
            &home(),
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &progress,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    Ok(CleanupOut {
        items: r
            .items
            .into_iter()
            .map(|i| CleanupItemOut {
                path: i.path,
                size: i.size,
                kind: i.kind,
            })
            .collect(),
        summary: r
            .summary
            .into_iter()
            .map(|(kind, count, size)| CleanupSummaryOut { kind, count, size })
            .collect(),
        scanned: r.scanned,
        truncated: r.truncated,
        protected_excluded: r.protected_excluded,
        report: report_out(&r.report),
    })
}

// ---- scan snapshots: saved per-folder totals, compared later ----
#[derive(Serialize, Deserialize, Clone)]
pub struct DirSnapFile {
    pub path: String,
    pub size: u64,
    pub files: u64,
}

#[derive(Serialize, Deserialize)]
pub struct SnapshotFile {
    pub id: String,
    pub name: String,
    pub root: String,
    pub created: i64,
    pub scanned: u64,
    pub total_bytes: u64,
    pub dirs: Vec<DirSnapFile>,
    /// v18: unreadable/skipped folders at save time. Old snapshot
    /// files without it still load (serde default).
    #[serde(default)]
    pub report: ScanReportOut,
}

#[derive(Serialize)]
pub struct SnapshotMeta {
    pub id: String,
    pub name: String,
    pub root: String,
    pub created: i64,
    pub scanned: u64,
    pub total_bytes: u64,
    pub dir_count: usize,
    pub report: ScanReportOut,
}

fn snapshots_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"));
    base.join("oma-tree").join("snapshots")
}

fn snapshot_path(id: &str) -> Option<PathBuf> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(snapshots_dir().join(format!("{id}.json")))
}

#[tauri::command]
async fn snapshot_save(
    app: tauri::AppHandle,
    path: String,
    name: Option<String>,
    epoch: Option<u64>,
) -> Result<SnapshotMeta, String> {
    let root = expand(&path);
    let root_str = root.to_string_lossy().to_string();
    let epoch = epoch.unwrap_or(0);
    let progress = analysis_progress(&app, epoch);
    let root2 = root.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        analyze::snapshot_collect(
            &root2,
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &progress,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    let created = now_secs();
    // Two snapshots saved within the same second used to share an
    // id and the second silently overwrote the first.
    let dir = snapshots_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut id = format!("snap-{created}");
    let mut n = 1;
    while path_taken(&dir.join(format!("{id}.json"))) {
        n += 1;
        id = format!("snap-{created}-{n}");
    }
    let name = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| root_str.clone());
    let file = SnapshotFile {
        id: id.clone(),
        name: name.clone(),
        root: root_str.clone(),
        created,
        scanned: r.scanned,
        total_bytes: r.total_bytes,
        dirs: r
            .dirs
            .into_iter()
            .map(|d| DirSnapFile {
                path: d.path,
                size: d.size,
                files: d.files,
            })
            .collect(),
        report: report_out(&r.report),
    };
    let dir_count = file.dirs.len();
    let text = serde_json::to_string(&file).map_err(|e| e.to_string())?;
    // O_EXCL: if another save grabbed this id after the check
    // above, pick the next id instead of overwriting its snapshot.
    let mut file = file;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(format!("{id}.json")))
        {
            Ok(mut f) => {
                use std::io::Write;
                // The id inside the file must match the file name.
                file.id = id.clone();
                let text = serde_json::to_string(&file).map_err(|e| e.to_string())?;
                f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
                id = format!("snap-{created}-{n}");
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let _ = text;
    Ok(SnapshotMeta {
        id,
        name,
        root: root_str,
        created,
        scanned: file.scanned,
        total_bytes: file.total_bytes,
        dir_count,
        report: file.report.clone(),
    })
}

#[tauri::command]
async fn snapshot_list() -> Vec<SnapshotMeta> {
    tauri::async_runtime::spawn_blocking(snapshot_list_impl)
        .await
        .unwrap_or_default()
}

fn snapshot_list_impl() -> Vec<SnapshotMeta> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(snapshots_dir()) {
        for e in rd.flatten() {
            if e.path().extension().map(|x| x == "json").unwrap_or(false) {
                if let Ok(text) = std::fs::read_to_string(e.path()) {
                    if let Ok(f) = serde_json::from_str::<SnapshotFile>(&text) {
                        out.push(SnapshotMeta {
                            id: f.id,
                            name: f.name,
                            root: f.root,
                            created: f.created,
                            scanned: f.scanned,
                            total_bytes: f.total_bytes,
                            dir_count: f.dirs.len(),
                            report: f.report,
                        });
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.created.cmp(&a.created));
    out
}

#[derive(Serialize)]
pub struct SnapDiffOut {
    pub path: String,
    pub old_size: u64,
    pub new_size: u64,
    pub delta: i64,
    pub old_files: u64,
    pub new_files: u64,
    pub kind: String,
}

#[derive(Serialize)]
pub struct SnapshotCompareOut {
    pub meta: SnapshotMeta,
    pub diffs: Vec<SnapDiffOut>,
    pub changed: usize,
    pub scanned: u64,
    pub total_bytes: u64,
    /// Report of the fresh scan (meta.report is the saved one).
    pub report: ScanReportOut,
}

#[tauri::command]
async fn snapshot_compare(
    app: tauri::AppHandle,
    id: String,
    epoch: Option<u64>,
) -> Result<SnapshotCompareOut, String> {
    let file_path = snapshot_path(&id).ok_or("Invalid snapshot id")?;
    let text = std::fs::read_to_string(&file_path).map_err(|e| e.to_string())?;
    let old: SnapshotFile = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let epoch = epoch.unwrap_or(0);
    let progress = analysis_progress(&app, epoch);
    let root = expand(&old.root);
    let result = tauri::async_runtime::spawn_blocking(move || {
        analyze::snapshot_collect(
            &root,
            scan::default_workers(),
            &|| epoch != 0 && epoch < ANALYSIS_EPOCH.load(Ordering::Relaxed),
            &progress,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let r = result.ok_or_else(|| "cancelled".to_string())?;
    let old_dirs: Vec<analyze::DirSnap> = old
        .dirs
        .iter()
        .map(|d| analyze::DirSnap {
            path: d.path.clone(),
            size: d.size,
            files: d.files,
        })
        .collect();
    let all = analyze::compare_snapshots(&old_dirs, &r.dirs, 5000);
    let changed = all.len();
    let diffs = all
        .into_iter()
        .take(1000)
        .map(|d| SnapDiffOut {
            path: d.path,
            old_size: d.old_size,
            new_size: d.new_size,
            delta: d.delta,
            old_files: d.old_files,
            new_files: d.new_files,
            kind: d.kind,
        })
        .collect();
    Ok(SnapshotCompareOut {
        meta: SnapshotMeta {
            id: old.id,
            name: old.name,
            root: old.root,
            created: old.created,
            scanned: old.scanned,
            total_bytes: old.total_bytes,
            dir_count: old.dirs.len(),
            report: old.report.clone(),
        },
        diffs,
        changed,
        scanned: r.scanned,
        total_bytes: r.total_bytes,
        report: report_out(&r.report),
    })
}

#[tauri::command]
async fn snapshot_delete(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = snapshot_path(&id).ok_or("Invalid snapshot id")?;
        std::fs::remove_file(path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            list_dir,
            list_subdirs,
            dir_size,
            dir_sizes,
            cached_sizes,
            cancel_scans,
            largest_files,
            find_duplicates,
            cancel_analysis,
            export_file,
            type_stats,
            oldest_files,
            cleanup_scan,
            snapshot_save,
            snapshot_list,
            snapshot_compare,
            snapshot_delete,
            home_path,
            places,
            disks,
            create_dir,
            rename_path,
            move_path,
            delete_path,
            open_path,
            extras::smart_status,
            extras::app_version,
            extras::check_update,
            extras::log_append,
            extras::log_export,
            extras::log_clear,
            extras::settings_backup,
            extras::settings_backups,
            extras::settings_restore,
            extras::export_pdf
        ])
        .run(tauri::generate_context!())
        .expect("error while running OMA-Tree");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn path_taken_includes_broken_symlink() {
        let dir = std::env::temp_dir().join(format!("omatree-lib-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("broken");
        std::os::unix::fs::symlink(dir.join("gone"), &link).unwrap();
        assert!(!link.exists());
        assert!(path_taken(&link));
        assert!(!path_taken(&dir.join("nothing")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Mutates $HOME; run explicitly with --ignored --test-threads=1.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn export_file_never_overwrites_or_follows_broken_symlink() {
        let dir = std::env::temp_dir().join(format!("omatree-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Downloads")).unwrap();
        // Broken symlink where the first export would land, pointing
        // at a file that must not be created/written through.
        let victim = dir.join("victim.txt");
        std::os::unix::fs::symlink(&victim, dir.join("Downloads/report.csv")).unwrap();
        let old_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &dir);
        let first = export_file_impl("report.csv".into(), "a,b\n1,2\n".into());
        let second = export_file_impl("report.csv".into(), "a,b\n3,4\n".into());
        match old_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        let first = first.unwrap();
        let second = second.unwrap();
        assert!(first.ends_with("report-2.csv"), "{first}");
        assert!(second.ends_with("report-3.csv"), "{second}");
        assert!(!victim.exists(), "export wrote through the broken symlink");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "a,b\n1,2\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

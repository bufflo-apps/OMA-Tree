mod analyze;
mod scan;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tauri::Emitter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

#[derive(Serialize)]
pub struct SizeResult {
    pub path: String,
    pub size: u64,
    pub files: u64,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn expand(p: &str) -> PathBuf {
    if p.is_empty() { return home(); }
    if p == "~" { return home(); }
    if let Some(rest) = p.strip_prefix("~/") { return home().join(rest); }
    PathBuf::from(p)
}

/// "/" and the home folder itself can be opened/bookmarked, but never
/// renamed, moved, or deleted from the UI.
fn is_protected(p: &Path) -> bool {
    p == Path::new("/") || p == home().as_path()
}

fn entry_of(e: &std::fs::DirEntry) -> Option<Entry> {
    let ft = e.file_type().ok()?;
    let meta = e.metadata().ok();
    let modified = meta.as_ref().and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    let path = e.path();
    Some(Entry {
        name: e.file_name().to_string_lossy().to_string(),
        is_dir: ft.is_dir() || (ft.is_symlink() && path.is_dir()),
        path: path.to_string_lossy().to_string(),
        is_symlink: ft.is_symlink(),
        size: if ft.is_file() { meta.map(|m| m.len()) } else { None },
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
fn list_dir(path: String) -> Result<ListResult, String> {
    let root = expand(&path);
    if !root.is_dir() { return Err(format!("Not a folder: {}", root.display())); }
    let raw: Vec<std::fs::DirEntry> = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let mut entries: Vec<Entry> = entries_parallel(raw);
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| cmp_name(&a.name, &b.name)));
    Ok(ListResult {
        parent: root.parent().map(|p| p.to_string_lossy().to_string()),
        path: root.to_string_lossy().to_string(),
        entries,
    })
}

/// Sub-folders only, for the left tree. Lazy: called when a node is expanded.
#[tauri::command]
fn list_subdirs(path: String) -> Result<Vec<Entry>, String> {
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
        scan::dir_sizes_parallel(std::slice::from_ref(&p), scan::default_workers(), &|| {
            epoch != 0 && epoch < SCAN_EPOCH.load(Ordering::Relaxed)
        }, &|_, _, _| {})
        .and_then(|v| v.into_iter().next())
    }).await.map_err(|e| e.to_string())?;
    let (size, files) = result.ok_or_else(|| "cancelled".to_string())?;
    Ok(SizeResult { path: root.to_string_lossy().to_string(), size, files })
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
}

fn statvfs_of(path: &str) -> Option<(u64, u64)> {
    // Returns (total bytes, available bytes).
    let c = std::ffi::CString::new(path).ok()?;
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 { return None; }
        let frsize = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
        let total = (st.f_blocks as u128 * frsize as u128).min(u64::MAX as u128) as u64;
        let free = (st.f_bavail as u128 * frsize as u128).min(u64::MAX as u128) as u64;
        Some((total, free))
    }
}

/// Real disks only: total / used / free per mount, from /proc/mounts +
/// statvfs. Cheap (no scanning), so the frontend can refresh it on every
/// navigation and after delete/move. Pseudo filesystems, snaps and
/// duplicate bind/subvolume mounts of the same device are filtered out.
#[tauri::command]
fn disks() -> Vec<Disk> {
    const KEEP: &[&str] = &["ext2","ext3","ext4","xfs","btrfs","f2fs","zfs","ntfs","ntfs3",
        "exfat","vfat","msdos","hfsplus","apfs","nfs","nfs4","cifs","smb3","fuseblk","bcachefs"];
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut by_device: std::collections::HashMap<String, Disk> = std::collections::HashMap::new();
    for line in mounts.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 { continue; }
        let (device, fstype) = (f[0], f[2]);
        if !KEEP.contains(&fstype) { continue; }
        // /proc/mounts escapes spaces etc. as octal (\040).
        let mount = f[1].replace("\\040", " ").replace("\\011", "\t");
        if mount.starts_with("/snap/") || mount.starts_with("/var/lib/docker") { continue; }
        let Some((total, free)) = statvfs_of(&mount) else { continue };
        if total == 0 { continue; }
        let disk = Disk { mount, device: device.to_string(), fstype: fstype.to_string(),
            total, used: total.saturating_sub(free), free };
        // Same device mounted several times (bind, btrfs subvolumes):
        // keep the shortest mount point, "/" wins.
        match by_device.get(device) {
            Some(old) if old.mount.len() <= disk.mount.len() => {}
            _ => { by_device.insert(device.to_string(), disk); }
        }
    }
    let mut out: Vec<Disk> = by_device.into_values().collect();
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out
}

#[tauri::command]
fn home_path() -> String { home().to_string_lossy().to_string() }

#[tauri::command]
fn places() -> Vec<Entry> {
    let mut out = Vec::new();
    let mut push = |name: &str, p: PathBuf| {
        if p.is_dir() {
            out.push(Entry { name: name.to_string(), path: p.to_string_lossy().to_string(),
                is_dir: true, is_symlink: false, size: None, modified: None });
        }
    };
    push("Home", home());
    for (n, d) in [("Desktop","Desktop"),("Documents","Documents"),("Downloads","Downloads"),
                   ("Music","Music"),("Pictures","Pictures"),("Videos","Videos")] {
        push(n, home().join(d));
    }
    push("/", PathBuf::from("/"));
    push("/mnt", PathBuf::from("/mnt"));
    push("/media", PathBuf::from("/media"));
    out
}

#[tauri::command]
fn create_dir(parent: String, name: String) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err("Invalid folder name".into());
    }
    let dest = expand(&parent).join(name);
    if dest.exists() { return Err(format!("Already exists: {}", dest.display())); }
    std::fs::create_dir(&dest).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
fn rename_path(path: String, new_name: String) -> Result<String, String> {
    let src = expand(&path);
    if is_protected(&src) { return Err("Refusing to rename this folder".into()); }
    let new_name = new_name.trim();
    if new_name.is_empty() || new_name.contains('/') { return Err("Invalid name".into()); }
    let dest = src.parent().ok_or("No parent folder")?.join(new_name);
    if dest.exists() { return Err(format!("Already exists: {}", dest.display())); }
    std::fs::rename(&src, &dest).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}

/// Move one item into a destination folder. Same-filesystem rename first;
/// cross-filesystem falls back to copy-then-delete. Never overwrites.
#[tauri::command]
async fn move_path(src: String, dest_dir: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = expand(&src);
        if is_protected(&src) { return Err("Refusing to move this folder".into()); }
        let dest_dir = expand(&dest_dir);
        if !dest_dir.is_dir() { return Err(format!("Not a folder: {}", dest_dir.display())); }
        let name = src.file_name().ok_or("Invalid source")?;
        let dest = dest_dir.join(name);
        if dest == src { return Err("Same folder".into()); }
        if dest.exists() { return Err(format!("Already exists: {}", dest.display())); }
        if src.is_dir() && dest_dir.starts_with(&src) {
            return Err("Cannot move a folder into itself".into());
        }
        match std::fs::rename(&src, &dest) {
            Ok(()) => Ok(dest.to_string_lossy().to_string()),
            Err(_) => {
                copy_recursive(&src, &dest)?;
                remove_recursive(&src)?;
                Ok(dest.to_string_lossy().to_string())
            }
        }
    }).await.map_err(|e| e.to_string())?
}

fn copy_recursive(src: &Path, dest: &Path) -> Result<(), String> {
    let ft = std::fs::symlink_metadata(src).map_err(|e| e.to_string())?.file_type();
    if ft.is_symlink() {
        #[cfg(unix)]
        {
            let target = std::fs::read_link(src).map_err(|e| e.to_string())?;
            std::os::unix::fs::symlink(&target, dest).map_err(|e| e.to_string())?;
            return Ok(());
        }
        #[cfg(not(unix))]
        return Err("Symlink copy not supported".into());
    }
    if ft.is_dir() {
        std::fs::create_dir(dest).map_err(|e| e.to_string())?;
        for e in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            copy_recursive(&e.path(), &dest.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dest).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn remove_recursive(p: &Path) -> Result<(), String> {
    let ft = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?.file_type();
    if ft.is_dir() && !ft.is_symlink() {
        std::fs::remove_dir_all(p).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(p).map_err(|e| e.to_string())
    }
}

/// Delete = move to the desktop Trash (~/.local/share/Trash) so it can be
/// restored from the file manager. Permanent only when asked explicitly.
#[tauri::command]
async fn delete_path(path: String, permanent: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = expand(&path);
        if is_protected(&src) {
            return Err("Refusing to delete this folder".into());
        }
        if permanent { return remove_recursive(&src); }
        let trash = home().join(".local/share/Trash");
        let files_dir = trash.join("files");
        let info_dir = trash.join("info");
        std::fs::create_dir_all(&files_dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&info_dir).map_err(|e| e.to_string())?;
        let base = src.file_name().ok_or("Invalid path")?.to_string_lossy().to_string();
        let mut name = base.clone();
        let mut n = 1;
        while files_dir.join(&name).exists() || info_dir.join(format!("{name}.trashinfo")).exists() {
            n += 1;
            name = format!("{base}.{n}");
        }
        let info = format!("[Trash Info]\nPath={}\nDeletionDate={}\n",
            src.to_string_lossy(), trash_date());
        std::fs::write(info_dir.join(format!("{name}.trashinfo")), info).map_err(|e| e.to_string())?;
        let dest = files_dir.join(&name);
        match std::fs::rename(&src, &dest) {
            Ok(()) => Ok(()),
            Err(_) => { copy_recursive(&src, &dest)?; remove_recursive(&src) }
        }
    }).await.map_err(|e| e.to_string())?
}

fn trash_date() -> String {
    // Local time without a chrono dependency: seconds since epoch is enough
    // for ordering; file managers tolerate the format loosely.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{secs}")
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    std::process::Command::new("xdg-open").arg(expand(&path)).spawn().map_err(|e| e.to_string())?;
    Ok(())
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
}

#[derive(Serialize, Deserialize, Clone)]
struct CacheEntry {
    size: u64,
    files: u64,
    at: i64,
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
        let map = std::fs::read_to_string(size_cache_path())
            .ok()
            .and_then(|text| serde_json::from_str::<HashMap<String, CacheEntry>>(&text).ok())
            .unwrap_or_default();
        Mutex::new(map)
    })
}

fn save_size_cache() {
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
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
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
fn cached_sizes(paths: Vec<String>) -> Vec<SizeResult> {
    let map = size_cache().lock().unwrap();
    paths
        .iter()
        .filter_map(|p| {
            map.get(p).map(|e| SizeResult { path: p.clone(), size: e.size, files: e.files })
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
            &|idx, size, files| {
                let _ = app2.emit(
                    "dir-size",
                    SizeEvent {
                        path: roots2[idx].to_string_lossy().to_string(),
                        size,
                        files,
                        epoch,
                        cached: false,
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
        .map(|(p, (size, files))| SizeResult {
            path: p.to_string_lossy().to_string(),
            size: *size,
            files: *files,
        })
        .collect();
    {
        let mut map = size_cache().lock().unwrap();
        let at = now_secs();
        for r in &out {
            map.insert(r.path.clone(), CacheEntry { size: r.size, files: r.files, at });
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
                        AnalysisProgress { phase: 0, done, total: 0, epoch },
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
                path: f.path,
                is_dir: false,
                is_symlink: false,
                size: Some(f.size),
                modified: f.modified,
            })
            .collect(),
        scanned: r.scanned,
        total_bytes: r.total_bytes,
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
                    AnalysisProgress { phase, done, total, epoch },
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
            .map(|g| DupGroupOut { size: g.size, hash: g.hash, files: g.files, wasted: g.wasted })
            .collect(),
        scanned: r.scanned,
        candidates: r.candidates,
        wasted_total: r.wasted_total,
        truncated: r.truncated,
    })
}

/// Write an export (CSV/JSON/HTML built by the frontend) into
/// ~/Downloads, never overwriting: a number is appended instead.
/// Returns the full path written.
#[tauri::command]
fn export_file(name: String, content: String) -> Result<String, String> {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    let safe = safe.trim_start_matches('.').to_string();
    if safe.is_empty() {
        return Err("Invalid export name".into());
    }
    let dir = home().join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (safe.clone(), String::new()),
    };
    let mut dest = dir.join(&safe);
    let mut n = 1;
    while dest.exists() {
        n += 1;
        dest = dir.join(format!("{stem}-{n}{ext}"));
    }
    std::fs::write(&dest, content).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}


// ---------------------------------------------------------------------------
// v17: type statistics, oldest files, cleanup, scan snapshots.
// ---------------------------------------------------------------------------

fn analysis_progress(app: &tauri::AppHandle, epoch: u64) -> impl Fn(u64) + Sync {
    let app = app.clone();
    let last = AtomicU64::new(0);
    move |batch: u64| {
        let done = last.fetch_add(batch, Ordering::Relaxed) + batch;
        if done % 50_000 < batch.max(1) {
            let _ = app.emit(
                "analysis-progress",
                AnalysisProgress { phase: 0, done, total: 0, epoch },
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
            .map(|t| TypeStatOut { ext: t.ext, category: t.category, count: t.count, size: t.size })
            .collect()
    };
    Ok(TypeStatsOut {
        types: conv(r.types),
        categories: conv(r.categories),
        scanned: r.scanned,
        total_bytes: r.total_bytes,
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
                path: f.path,
                is_dir: false,
                is_symlink: false,
                size: Some(f.size),
                modified: f.modified,
            })
            .collect(),
        scanned: r.scanned,
        total_bytes: r.total_bytes,
        buckets: r
            .buckets
            .into_iter()
            .map(|b| AgeBucketOut { key: b.key, count: b.count, size: b.size })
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
            .map(|i| CleanupItemOut { path: i.path, size: i.size, kind: i.kind })
            .collect(),
        summary: r
            .summary
            .into_iter()
            .map(|(kind, count, size)| CleanupSummaryOut { kind, count, size })
            .collect(),
        scanned: r.scanned,
        truncated: r.truncated,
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
}

fn snapshots_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"));
    base.join("oma-tree").join("snapshots")
}

fn snapshot_path(id: &str) -> Option<PathBuf> {
    if id.is_empty()
        || !id.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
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
    let id = format!("snap-{created}");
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
            .map(|d| DirSnapFile { path: d.path, size: d.size, files: d.files })
            .collect(),
    };
    let dir_count = file.dirs.len();
    let dir = snapshots_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string(&file).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{id}.json")), text).map_err(|e| e.to_string())?;
    Ok(SnapshotMeta {
        id,
        name,
        root: root_str,
        created,
        scanned: file.scanned,
        total_bytes: file.total_bytes,
        dir_count,
    })
}

#[tauri::command]
fn snapshot_list() -> Vec<SnapshotMeta> {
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
        .map(|d| analyze::DirSnap { path: d.path.clone(), size: d.size, files: d.files })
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
        },
        diffs,
        changed,
        scanned: r.scanned,
        total_bytes: r.total_bytes,
    })
}

#[tauri::command]
fn snapshot_delete(id: String) -> Result<(), String> {
    let path = snapshot_path(&id).ok_or("Invalid snapshot id")?;
    std::fs::remove_file(path).map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            list_dir, list_subdirs, dir_size, dir_sizes, cached_sizes, cancel_scans,
            largest_files, find_duplicates, cancel_analysis, export_file,
            type_stats, oldest_files, cleanup_scan,
            snapshot_save, snapshot_list, snapshot_compare, snapshot_delete,
            home_path, places, disks,
            create_dir, rename_path, move_path, delete_path, open_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running OMA-Tree");
}

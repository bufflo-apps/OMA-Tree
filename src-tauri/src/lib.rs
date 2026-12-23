use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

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
    Some(Entry {
        name: e.file_name().to_string_lossy().to_string(),
        path: e.path().to_string_lossy().to_string(),
        is_dir: ft.is_dir() || (ft.is_symlink() && e.path().is_dir()),
        is_symlink: ft.is_symlink(),
        size: if ft.is_file() { meta.map(|m| m.len()) } else { None },
        modified,
    })
}

/// Immediate children only. No recursion, no folder sizes: this is the fast path
/// that makes startup and navigation instant even on huge disks.
#[tauri::command]
fn list_dir(path: String) -> Result<ListResult, String> {
    let root = expand(&path);
    if !root.is_dir() { return Err(format!("Not a folder: {}", root.display())); }
    let mut entries: Vec<Entry> = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| entry_of(&e))
        .collect();
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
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
    let mut dirs: Vec<Entry> = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| entry_of(&e))
        .filter(|e| e.is_dir)
        .collect();
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(dirs)
}

fn dir_size_inner(path: &Path, visited: &mut HashSet<(u64, u64)>) -> (u64, u64) {
    let mut total = 0u64;
    let mut files = 0u64;
    let rd = match std::fs::read_dir(path) { Ok(r) => r, Err(_) => return (0, 0) };
    for e in rd.flatten() {
        let ft = match e.file_type() { Ok(f) => f, Err(_) => continue };
        if ft.is_symlink() { continue; }
        if ft.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if let Ok(m) = e.metadata() {
                    if !visited.insert((m.dev(), m.ino())) { continue; }
                }
            }
            let (s, f) = dir_size_inner(&e.path(), visited);
            total += s; files += f;
        } else if ft.is_file() {
            if let Ok(m) = e.metadata() { total += m.len(); files += 1; }
        }
    }
    (total, files)
}

/// Size of ONE folder, on a blocking thread so the window never freezes.
/// The frontend asks per visible folder, a few at a time, and fills rows in.
#[tauri::command]
async fn dir_size(path: String) -> Result<SizeResult, String> {
    let root = expand(&path);
    let p = root.clone();
    let (size, files) = tauri::async_runtime::spawn_blocking(move || {
        let mut v = HashSet::new();
        dir_size_inner(&p, &mut v)
    }).await.map_err(|e| e.to_string())?;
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

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            list_dir, list_subdirs, dir_size, home_path, places, disks,
            create_dir, rename_path, move_path, delete_path, open_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running OMA-Tree");
}

//! v16 analysis: largest files and duplicate files.
//!
//! Both ride on the parallel walk in scan.rs. Largest keeps only a
//! bounded top-N heap, so memory does not grow with the tree.
//! Duplicates group by size first, then by a head+tail sample hash,
//! then by a full SHA-256 — files are only read when their size (and
//! then their sample) collides with another file. Hashing runs in
//! parallel. No Tauri/serde dependency, so this is unit-testable with
//! plain rustc (scan.rs is included by path for the standalone test).

use crate::scan::{walk_files_parallel, FileRec, RecKind, ScanReport};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

// ---------------------------------------------------------------- SHA-256
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Sha256 {
    pub fn new() -> Self {
        Sha256 {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total: 0,
        }
    }
    fn block(&mut self, b: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b2, mut c, mut d, mut e, mut f, mut g, mut h) = (
            self.h[0], self.h[1], self.h[2], self.h[3], self.h[4], self.h[5], self.h[6], self.h[7],
        );
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b2) ^ (a & c) ^ (b2 & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b2;
            b2 = a;
            a = t1.wrapping_add(t2);
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b2);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        self.h[5] = self.h[5].wrapping_add(f);
        self.h[6] = self.h[6].wrapping_add(g);
        self.h[7] = self.h[7].wrapping_add(h);
    }
    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let b = self.buf;
                self.block(&b);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            self.block(&data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }
    pub fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        // Append length without counting it in `total` again: feed the
        // 8 length bytes through the block machinery manually.
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let b = self.buf;
        self.block(&b);
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.h[i].to_be_bytes());
        }
        out
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finish().iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_full(path: &str) -> Option<[u8; 32]> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finish())
}

/// Head + tail sample: cheap filter before reading whole files.
fn hash_sample(path: &str, size: u64) -> Option<[u8; 32]> {
    const SAMPLE: u64 = 64 * 1024;
    if size <= SAMPLE * 2 {
        return hash_full(path);
    }
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    h.update(&size.to_be_bytes());
    let mut buf = vec![0u8; SAMPLE as usize];
    f.read_exact(&mut buf).ok()?;
    h.update(&buf);
    f.seek(SeekFrom::Start(size - SAMPLE)).ok()?;
    f.read_exact(&mut buf).ok()?;
    h.update(&buf);
    Some(h.finish())
}

// ---------------------------------------------------------------- largest
pub struct LargestResult {
    pub files: Vec<FileRec>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub report: ScanReport,
}

/// Top `limit` files under root (size >= min_size), largest first.
/// Only the heap is kept, never the whole listing.
pub fn largest_files(
    root: &Path,
    limit: usize,
    min_size: u64,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    progress: &(dyn Fn(u64) + Sync),
) -> Option<LargestResult> {
    let limit = limit.clamp(1, 5000);
    // Reverse(size) min-heap of (size, path, modified, is_symlink).
    // The flag used to be dropped here, so largest/oldest rows never
    // showed the symlink marker the UI checks for.
    let heap: Mutex<BinaryHeap<Reverse<(u64, String, Option<i64>, bool)>>> =
        Mutex::new(BinaryHeap::new());
    let scanned = AtomicU64::new(0);
    let outcome = walk_files_parallel(root, workers, cancelled, &|batch| {
        let mut h = heap.lock().unwrap();
        for f in batch {
            if f.kind != RecKind::File && f.kind != RecKind::Symlink {
                continue;
            }
            scanned.fetch_add(1, Ordering::Relaxed);
            if !f.counted || f.size < min_size {
                continue;
            }
            let is_symlink = f.is_symlink();
            if h.len() < limit {
                h.push(Reverse((f.size, f.path, f.modified, is_symlink)));
            } else if let Some(Reverse((min, _, _, _))) = h.peek() {
                if f.size > *min {
                    h.pop();
                    h.push(Reverse((f.size, f.path, f.modified, is_symlink)));
                }
            }
        }
        progress(scanned.load(Ordering::Relaxed));
    })?;
    let mut files: Vec<FileRec> = heap
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|Reverse((size, path, modified, is_symlink))| {
            let mut rec = FileRec::simple(path, size, modified);
            if is_symlink {
                rec.kind = RecKind::Symlink;
            }
            rec
        })
        .collect();
    files.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    Some(LargestResult {
        files,
        scanned: outcome.scanned,
        total_bytes: outcome.total_bytes,
        report: outcome.report,
    })
}

// ---------------------------------------------------------------- duplicates
pub struct DupGroup {
    pub size: u64,
    pub hash: String,
    pub files: Vec<String>,
    pub wasted: u64,
}

pub struct DupResult {
    pub groups: Vec<DupGroup>,
    pub scanned: u64,
    pub candidates: u64,
    pub wasted_total: u64,
    pub truncated: bool,
    pub report: ScanReport,
}

/// Cap on files held for grouping; beyond it the scan stops collecting
/// (reported as truncated) instead of eating all memory.
const MAX_GROUP_FILES: usize = 2_000_000;
const MAX_GROUPS: usize = 1000;

fn hash_parallel(
    items: &[FileRec],
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    sample: bool,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Option<Vec<Option<[u8; 32]>>> {
    let results: Vec<Mutex<Option<[u8; 32]>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicU64::new(0);
    let done = AtomicU64::new(0);
    let workers = workers.clamp(1, 32).min(items.len().max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if cancelled() {
                    return;
                }
                let i = next.fetch_add(1, Ordering::Relaxed) as usize;
                if i >= items.len() {
                    return;
                }
                let f = &items[i];
                let h = if sample {
                    hash_sample(&f.path, f.size)
                } else {
                    hash_full(&f.path)
                };
                *results[i].lock().unwrap() = h;
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                if d % 64 == 0 || d as usize == items.len() {
                    progress(d, items.len() as u64);
                }
            });
        }
    });
    if cancelled() {
        return None;
    }
    Some(
        results
            .into_iter()
            .map(|m| m.into_inner().unwrap())
            .collect(),
    )
}

pub fn find_duplicates(
    root: &Path,
    min_size: u64,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    // (phase, done, total): phase 0=scan 1=sample hash 2=full hash
    progress: &(dyn Fn(u32, u64, u64) + Sync),
) -> Option<DupResult> {
    let collected: Mutex<Vec<FileRec>> = Mutex::new(Vec::new());
    let truncated = std::sync::atomic::AtomicBool::new(false);
    let outcome = walk_files_parallel(root, workers, cancelled, &|batch| {
        let mut c = collected.lock().unwrap();
        for f in batch {
            // Symlinks never duplicate-count their target; hard-link
            // paths stay as candidates but wasted space below counts
            // unique inodes only.
            if f.kind != RecKind::File || f.size < min_size || f.size == 0 {
                continue;
            }
            if c.len() >= MAX_GROUP_FILES {
                truncated.store(true, Ordering::Relaxed);
                continue;
            }
            c.push(f);
        }
        progress(0, c.len() as u64, 0);
    })?;
    let scanned = outcome.scanned;
    let report = outcome.report;
    let files = collected.into_inner().unwrap();

    // Group by size; only collisions can be duplicates.
    let mut by_size: HashMap<u64, Vec<FileRec>> = HashMap::new();
    for f in files {
        by_size.entry(f.size).or_default().push(f);
    }
    let mut candidates: Vec<FileRec> = Vec::new();
    for (_, group) in by_size {
        if group.len() > 1 {
            candidates.extend(group);
        }
    }
    let candidate_count = candidates.len() as u64;
    if candidates.is_empty() {
        return Some(DupResult {
            groups: Vec::new(),
            scanned,
            candidates: 0,
            wasted_total: 0,
            truncated: truncated.load(Ordering::Relaxed),
            report,
        });
    }

    // Sample hash, regroup by (size, sample).
    let sample_hashes = hash_parallel(&candidates, workers, cancelled, true, &|d, t| {
        progress(1, d, t)
    })?;
    let mut by_sample: HashMap<(u64, [u8; 32]), Vec<FileRec>> = HashMap::new();
    for (f, h) in candidates.into_iter().zip(sample_hashes) {
        if let Some(h) = h {
            by_sample.entry((f.size, h)).or_default().push(f);
        }
    }
    let mut finalists: Vec<FileRec> = Vec::new();
    for (_, group) in by_sample {
        if group.len() > 1 {
            finalists.extend(group);
        }
    }
    if finalists.is_empty() {
        return Some(DupResult {
            groups: Vec::new(),
            scanned,
            candidates: candidate_count,
            wasted_total: 0,
            truncated: truncated.load(Ordering::Relaxed),
            report,
        });
    }

    // Full hash decides.
    let full_hashes = hash_parallel(&finalists, workers, cancelled, false, &|d, t| {
        progress(2, d, t)
    })?;
    let mut by_hash: HashMap<(u64, [u8; 32]), Vec<FileRec>> = HashMap::new();
    for (f, h) in finalists.into_iter().zip(full_hashes) {
        if let Some(h) = h {
            by_hash.entry((f.size, h)).or_default().push(f);
        }
    }
    let mut groups: Vec<DupGroup> = Vec::new();
    let mut wasted_total: u64 = 0;
    for ((size, hash), recs) in by_hash {
        // Hard-link paths share one inode: deleting extra paths frees
        // nothing, so wasted space counts unique inodes only. A group
        // that is only hard links of one file is not a duplicate group.
        let unique: std::collections::HashSet<(u64, u64)> =
            recs.iter().map(|f| (f.dev, f.ino)).collect();
        if unique.len() < 2 {
            continue;
        }
        let mut paths: Vec<String> = recs.into_iter().map(|f| f.path).collect();
        paths.sort();
        let wasted = size * (unique.len() as u64 - 1);
        wasted_total = wasted_total.saturating_add(wasted);
        groups.push(DupGroup {
            size,
            hash: hash.iter().map(|b| format!("{b:02x}")).collect(),
            files: paths,
            wasted,
        });
    }
    groups.sort_by(|a, b| {
        b.wasted
            .cmp(&a.wasted)
            .then_with(|| a.files[0].cmp(&b.files[0]))
    });
    let truncated_groups = groups.len() > MAX_GROUPS;
    groups.truncate(MAX_GROUPS);
    Some(DupResult {
        groups,
        scanned,
        candidates: candidate_count,
        wasted_total,
        truncated: truncated.load(Ordering::Relaxed) || truncated_groups,
        report,
    })
}

// ---------------------------------------------------------------- v17/v18
// QDirStat/TreeSize-style: file-type statistics, oldest files,
// cleanup candidates, and scan snapshots with comparison.

pub fn category_of(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tiff" | "tif" | "svg" | "ico"
        | "avif" | "heic" | "raw" | "cr2" | "nef" | "dng" => "image",
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "flv" | "m4v" | "mpg" | "mpeg" | "mts" => {
            "video"
        }
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" | "wma" | "aiff" | "ape"
        | "dsf" => "audio",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
        | "txt" | "md" | "rtf" | "epub" | "csv" => "document",
        "zip" | "tar" | "gz" | "bz2" | "xz" | "7z" | "rar" | "zst" | "iso" | "img" | "dmg" => {
            "archive"
        }
        "rs" | "js" | "ts" | "py" | "go" | "c" | "h" | "cpp" | "hpp" | "java" | "kt" | "swift"
        | "rb" | "php" | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "sh" | "sql" => "code",
        "exe" | "dll" | "so" | "dylib" | "deb" | "rpm" | "appimage" | "bin" | "o" | "a" => {
            "program"
        }
        _ => "other",
    }
}

pub fn ext_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 12 => {
            ext.to_lowercase()
        }
        _ => "(none)".to_string(),
    }
}

pub struct TypeStat {
    pub ext: String,
    pub category: String,
    pub count: u64,
    pub size: u64,
}

pub struct TypeResult {
    pub types: Vec<TypeStat>,
    pub categories: Vec<TypeStat>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub report: ScanReport,
}

pub fn type_stats(
    root: &Path,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    progress: &(dyn Fn(u64) + Sync),
) -> Option<TypeResult> {
    let map: Mutex<HashMap<String, (u64, u64)>> = Mutex::new(HashMap::new());
    let outcome = walk_files_parallel(root, workers, cancelled, &|batch| {
        // Aggregate the batch locally, merge once (no per-file lock).
        let mut local: HashMap<String, (u64, u64)> = HashMap::new();
        for f in &batch {
            if !f.counted {
                continue;
            }
            let e = local.entry(ext_of(&f.path)).or_default();
            e.0 += 1;
            e.1 += f.size;
        }
        let mut m = map.lock().unwrap();
        for (ext, (count, size)) in local {
            let e = m.entry(ext).or_default();
            e.0 += count;
            e.1 += size;
        }
        progress(batch.len() as u64);
    })?;
    let mut types: Vec<TypeStat> = map
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(ext, (count, size))| TypeStat {
            category: category_of(&ext).to_string(),
            ext,
            count,
            size,
        })
        .collect();
    types.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.ext.cmp(&b.ext)));
    let mut cat_map: HashMap<String, (u64, u64)> = HashMap::new();
    for t in &types {
        let e = cat_map.entry(t.category.clone()).or_default();
        e.0 += t.count;
        e.1 += t.size;
    }
    let mut categories: Vec<TypeStat> = cat_map
        .into_iter()
        .map(|(category, (count, size))| TypeStat {
            ext: category.clone(),
            category,
            count,
            size,
        })
        .collect();
    categories.sort_by(|a, b| b.size.cmp(&a.size));
    types.truncate(300);
    Some(TypeResult {
        types,
        categories,
        scanned: outcome.scanned,
        total_bytes: outcome.total_bytes,
        report: outcome.report,
    })
}

pub struct AgeBucket {
    pub key: String,
    pub count: u64,
    pub size: u64,
}

pub struct OldestResult {
    pub files: Vec<FileRec>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub buckets: Vec<AgeBucket>,
    pub report: ScanReport,
}

/// Oldest `limit` files (modified <= now - min_age_days), oldest first,
/// plus age distribution over the whole tree.
pub fn oldest_files(
    root: &Path,
    limit: usize,
    min_age_days: i64,
    now: i64,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    progress: &(dyn Fn(u64) + Sync),
) -> Option<OldestResult> {
    let limit = limit.clamp(1, 5000);
    let cutoff = now - min_age_days.max(0) * 86_400;
    // Max-heap by modified: keep the `limit` smallest timestamps.
    let heap: Mutex<BinaryHeap<(i64, String, u64, bool)>> = Mutex::new(BinaryHeap::new());
    let buckets: Mutex<HashMap<&'static str, (u64, u64)>> = Mutex::new(HashMap::new());
    let outcome = walk_files_parallel(root, workers, cancelled, &|batch| {
        let batch_len = batch.len() as u64;
        let mut h = heap.lock().unwrap();
        let mut b = buckets.lock().unwrap();
        for f in batch {
            if !f.counted {
                continue;
            }
            let key = match f.modified {
                None => "unknown",
                Some(m) => {
                    let age = now - m;
                    if age < 30 * 86_400 {
                        "30d"
                    } else if age < 180 * 86_400 {
                        "180d"
                    } else if age < 365 * 86_400 {
                        "1y"
                    } else if age < 3 * 365 * 86_400 {
                        "3y"
                    } else {
                        "old"
                    }
                }
            };
            let e = b.entry(key).or_default();
            e.0 += 1;
            e.1 += f.size;
            if let Some(m) = f.modified {
                if m <= cutoff {
                    let is_symlink = f.is_symlink();
                    if h.len() < limit {
                        h.push((m, f.path, f.size, is_symlink));
                    } else if let Some((max, _, _, _)) = h.peek() {
                        if m < *max {
                            h.pop();
                            h.push((m, f.path, f.size, is_symlink));
                        }
                    }
                }
            }
        }
        // v18 bug fix: progress used to report 0 forever. Report the
        // batch size like every other analysis; the caller accumulates.
        progress(batch_len);
    })?;
    let mut files: Vec<FileRec> = heap
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(modified, path, size, is_symlink)| {
            let mut rec = FileRec::simple(path, size, Some(modified));
            if is_symlink {
                rec.kind = RecKind::Symlink;
            }
            rec
        })
        .collect();
    files.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    let bmap = buckets.into_inner().unwrap();
    let buckets = ["30d", "180d", "1y", "3y", "old", "unknown"]
        .iter()
        .map(|k| {
            let (count, size) = bmap.get(k).copied().unwrap_or((0, 0));
            AgeBucket {
                key: k.to_string(),
                count,
                size,
            }
        })
        .collect();
    Some(OldestResult {
        files,
        scanned: outcome.scanned,
        total_bytes: outcome.total_bytes,
        buckets,
        report: outcome.report,
    })
}

pub struct CleanupItem {
    pub path: String,
    pub size: u64,
    pub kind: String,
}

pub struct CleanupResult {
    pub items: Vec<CleanupItem>,
    /// (kind, count, size) for every kind, even when items are capped.
    pub summary: Vec<(String, u64, u64)>,
    pub scanned: u64,
    pub truncated: bool,
    /// Candidates dropped because they are in a protected system or
    /// credential path (/etc, ~/.ssh, ...). Shown to the user so
    /// the exclusion is not silent.
    pub protected_excluded: u64,
    pub report: ScanReport,
}

pub fn cleanup_kind(path: &str, size: u64) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_lowercase();
    if size == 0 {
        return Some("empty_file");
    }
    if lower == ".ds_store" || lower == "thumbs.db" || lower == "desktop.ini" {
        return Some("temp");
    }
    if path.contains("/.cache/") || path.contains("/__pycache__/") || path.contains("/.thumbnails/")
    {
        return Some("cache");
    }
    if lower.ends_with('~')
        || lower.ends_with(".bak")
        || lower.ends_with(".old")
        || lower.ends_with(".orig")
    {
        return Some("backup");
    }
    match ext_of(path).as_str() {
        "tmp" | "temp" | "part" | "crdownload" | "swp" | "swo" | "download" => Some("temp"),
        _ => None,
    }
}

const MAX_CLEANUP_ITEMS: usize = 5000;

pub fn cleanup_scan(
    root: &Path,
    home_dir: &Path,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    progress: &(dyn Fn(u64) + Sync),
) -> Option<CleanupResult> {
    let items: Mutex<Vec<CleanupItem>> = Mutex::new(Vec::new());
    let summary: Mutex<HashMap<&'static str, (u64, u64)>> = Mutex::new(HashMap::new());
    let truncated = std::sync::atomic::AtomicBool::new(false);
    let protected_excluded = std::sync::atomic::AtomicU64::new(0);
    // v23: protected system/credential paths are never cleanup
    // candidates. Scan paths are canonical-root based and the walk
    // does not follow symlinked folders, so the spelled check in
    // the checker decides this without a syscall per file.
    let checker = crate::core_ops::ProtectedChecker::new(home_dir);
    let add = |items: &Mutex<Vec<CleanupItem>>,
               summary: &Mutex<HashMap<&'static str, (u64, u64)>>,
               item: CleanupItem| {
        if checker.is_protected_spelled(Path::new(&item.path)) {
            protected_excluded.fetch_add(1, Ordering::Relaxed);
            return;
        }
        {
            let mut s = summary.lock().unwrap();
            let e = s
                .entry(match item.kind.as_str() {
                    "empty_file" => "empty_file",
                    "temp" => "temp",
                    "cache" => "cache",
                    "backup" => "backup",
                    "broken_link" => "broken_link",
                    _ => "empty_dir",
                })
                .or_default();
            e.0 += 1;
            e.1 += item.size;
        }
        let mut v = items.lock().unwrap();
        if v.len() >= MAX_CLEANUP_ITEMS {
            truncated.store(true, Ordering::Relaxed);
            // Keep the largest: replace the current minimum if bigger.
            if let Some((i, min)) = v.iter().enumerate().min_by_key(|(_, x)| x.size) {
                if item.size > min.size {
                    v[i] = item;
                }
            }
        } else {
            v.push(item);
        }
    };
    // v18: ONE parallel pass. The walk already reports broken
    // symlinks and empty folders, so the old second single-threaded
    // directory walk is gone.
    let outcome = walk_files_parallel(root, workers, cancelled, &|batch| {
        for f in &batch {
            match f.kind {
                RecKind::EmptyDir => add(
                    &items,
                    &summary,
                    CleanupItem {
                        path: f.path.clone(),
                        size: 0,
                        kind: "empty_dir".to_string(),
                    },
                ),
                RecKind::Symlink if f.broken => add(
                    &items,
                    &summary,
                    CleanupItem {
                        path: f.path.clone(),
                        size: f.size,
                        kind: "broken_link".to_string(),
                    },
                ),
                RecKind::File if f.counted => {
                    if let Some(kind) = cleanup_kind(&f.path, f.size) {
                        add(
                            &items,
                            &summary,
                            CleanupItem {
                                path: f.path.clone(),
                                size: f.size,
                                kind: kind.to_string(),
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        progress(batch.len() as u64);
    })?;
    let mut items = items.into_inner().unwrap();
    items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    let smap = summary.into_inner().unwrap();
    let summary = [
        "cache",
        "temp",
        "backup",
        "empty_file",
        "empty_dir",
        "broken_link",
    ]
    .iter()
    .map(|k| {
        let (count, size) = smap.get(k).copied().unwrap_or((0, 0));
        (k.to_string(), count, size)
    })
    .collect();
    Some(CleanupResult {
        items,
        summary,
        scanned: outcome.scanned,
        truncated: truncated.load(Ordering::Relaxed),
        protected_excluded: protected_excluded.load(Ordering::Relaxed),
        report: outcome.report,
    })
}

#[derive(Clone, Debug)]
pub struct DirSnap {
    pub path: String,
    pub size: u64,
    pub files: u64,
}

pub struct SnapshotResult {
    pub dirs: Vec<DirSnap>,
    pub scanned: u64,
    pub total_bytes: u64,
    pub truncated: bool,
    pub report: ScanReport,
}

const MAX_SNAPSHOT_DIRS: usize = 100_000;

/// Per-folder totals for the whole tree (every ancestor up to root),
/// the unit snapshots are saved and compared in.
pub fn snapshot_collect(
    root: &Path,
    workers: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
    progress: &(dyn Fn(u64) + Sync),
) -> Option<SnapshotResult> {
    // Records carry canonical paths (scan.rs canonicalizes the root),
    // so the root we compare ancestors against must be canonical too.
    // With a relative or symlinked root the old code never matched,
    // walked ancestors all the way to "/" and added a bogus 0-byte
    // entry for the root as given.
    let root_str = std::fs::canonicalize(root)
        .unwrap_or_else(|_| {
            if root.is_absolute() {
                root.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("/"))
                    .join(root)
            }
        })
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string();
    let root_str = if root_str.is_empty() {
        "/".to_string()
    } else {
        root_str
    };
    let map: Mutex<HashMap<String, (u64, u64)>> = Mutex::new(HashMap::new());
    let truncated = std::sync::atomic::AtomicBool::new(false);
    let outcome = walk_files_parallel(root, workers, cancelled, &|batch| {
        // v18: aggregate each batch locally (ancestors included), then
        // merge into the shared map once per batch.
        let mut local: HashMap<String, (u64, u64)> = HashMap::new();
        for f in &batch {
            // files counts counted regular files only, matching the
            // folder-size scan (symlinks contribute their link size
            // but are not files). Records that contribute nothing
            // (hard-link duplicate, fifo, skipped/unreadable/empty
            // folder) still create their folder entry: a folder
            // holding only such items used to vanish from snapshots.
            let (size, files) = match f.kind {
                RecKind::File if f.counted => (f.size, 1),
                RecKind::Symlink if f.counted => (f.size, 0),
                _ => (0, 0),
            };
            // Start at the folder itself for dir records, at the
            // parent folder for files, and walk up to the root —
            // never above it.
            let start = if matches!(
                f.kind,
                RecKind::EmptyDir | RecKind::UnreadableDir | RecKind::SkippedDir
            ) {
                Some(f.path.clone())
            } else {
                f.path.rsplit_once('/').map(|(d, _)| d.to_string())
            };
            let mut dir = start;
            while let Some(d) = dir {
                let d = if d.is_empty() { "/".to_string() } else { d };
                if d != root_str
                    && !std::path::Path::new(&d).starts_with(std::path::Path::new(&root_str))
                {
                    break;
                }
                let e = local.entry(d.clone()).or_default();
                e.0 += size;
                e.1 += files;
                if d == root_str || d == "/" {
                    break;
                }
                dir = d.rsplit_once('/').map(|(p, _)| p.to_string());
            }
        }
        let mut m = map.lock().unwrap();
        for (d, (size, files)) in local {
            if m.len() >= MAX_SNAPSHOT_DIRS && !m.contains_key(&d) {
                truncated.store(true, Ordering::Relaxed);
                continue;
            }
            let e = m.entry(d).or_default();
            e.0 += size;
            e.1 += files;
        }
        progress(batch.len() as u64);
    })?;
    let mut dirs: Vec<DirSnap> = map
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(path, (size, files))| DirSnap { path, size, files })
        .collect();
    if !dirs.iter().any(|d| d.path == root_str) {
        dirs.push(DirSnap {
            path: root_str,
            size: 0,
            files: 0,
        });
    }
    dirs.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    Some(SnapshotResult {
        dirs,
        scanned: outcome.scanned,
        total_bytes: outcome.total_bytes,
        truncated: truncated.load(Ordering::Relaxed),
        report: outcome.report,
    })
}

pub struct SnapDiff {
    pub path: String,
    pub old_size: u64,
    pub new_size: u64,
    pub delta: i64,
    pub old_files: u64,
    pub new_files: u64,
    pub kind: String, // grown | shrunk | new | deleted
}

pub fn compare_snapshots(old: &[DirSnap], new: &[DirSnap], limit: usize) -> Vec<SnapDiff> {
    let old_map: HashMap<&str, &DirSnap> = old.iter().map(|d| (d.path.as_str(), d)).collect();
    let new_map: HashMap<&str, &DirSnap> = new.iter().map(|d| (d.path.as_str(), d)).collect();
    let mut out: Vec<SnapDiff> = Vec::new();
    for (path, n) in &new_map {
        match old_map.get(path) {
            None => out.push(SnapDiff {
                path: path.to_string(),
                old_size: 0,
                new_size: n.size,
                delta: n.size as i64,
                old_files: 0,
                new_files: n.files,
                kind: "new".to_string(),
            }),
            Some(o) if o.size != n.size || o.files != n.files => out.push(SnapDiff {
                path: path.to_string(),
                old_size: o.size,
                new_size: n.size,
                delta: n.size as i64 - o.size as i64,
                old_files: o.files,
                new_files: n.files,
                kind: if n.size >= o.size { "grown" } else { "shrunk" }.to_string(),
            }),
            _ => {}
        }
    }
    for (path, o) in &old_map {
        if !new_map.contains_key(path) {
            out.push(SnapDiff {
                path: path.to_string(),
                old_size: o.size,
                new_size: 0,
                delta: -(o.size as i64),
                old_files: o.files,
                new_files: 0,
                kind: "deleted".to_string(),
            });
        }
    }
    out.sort_by(|a, b| {
        b.delta
            .unsigned_abs()
            .cmp(&a.delta.unsigned_abs())
            .then_with(|| a.path.cmp(&b.path))
    });
    out.truncate(limit.clamp(1, 5000));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omatree-analyze-test-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 1,000,000 x 'a' — exercises buffering across blocks.
        let data = vec![b'a'; 1_000_000];
        let mut h = Sha256::new();
        for chunk in data.chunks(7777) {
            h.update(chunk);
        }
        let hex: String = h.finish().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn largest_top_n() {
        let root = temp_root("largest");
        for i in 0..200 {
            fs::write(root.join(format!("f{i}.bin")), vec![0u8; i * 10]).unwrap();
        }
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/big.bin"), vec![0u8; 99999]).unwrap();
        let r = largest_files(&root, 5, 0, 4, &|| false, &|_| {}).unwrap();
        assert_eq!(r.scanned, 201);
        assert_eq!(r.files.len(), 5);
        assert_eq!(r.files[0].size, 99999);
        assert!(r.files.windows(2).all(|w| w[0].size >= w[1].size));
        let r2 = largest_files(&root, 500, 1000, 4, &|| false, &|_| {}).unwrap();
        assert!(r2.files.iter().all(|f| f.size >= 1000));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn duplicates_found_and_same_size_different_content_excluded() {
        let root = temp_root("dup");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        let payload = vec![7u8; 300_000]; // > sample size: exercises sample+full
        fs::write(root.join("a/x.bin"), &payload).unwrap();
        fs::write(root.join("b/y.bin"), &payload).unwrap();
        fs::write(root.join("b/z.bin"), &payload).unwrap();
        let mut different = payload.clone();
        different[150_000] = 9; // same size, same head/tail, differs in middle
        fs::write(root.join("a/w.bin"), &different).unwrap();
        fs::write(root.join("a/small1.txt"), b"hello").unwrap();
        fs::write(root.join("b/small2.txt"), b"hello").unwrap();
        fs::write(root.join("a/unique.bin"), vec![1u8; 12345]).unwrap();
        let r = find_duplicates(&root, 1, 4, &|| false, &|_, _, _| {}).unwrap();
        assert_eq!(
            r.groups.len(),
            2,
            "groups: {:?}",
            r.groups.iter().map(|g| &g.files).collect::<Vec<_>>()
        );
        let big = &r.groups[0];
        assert_eq!(big.files.len(), 3);
        assert_eq!(big.wasted, 600_000);
        assert_eq!(r.wasted_total, 600_000 + 5);
        // min_size filters the small pair out.
        let r2 = find_duplicates(&root, 1000, 4, &|| false, &|_, _, _| {}).unwrap();
        assert_eq!(r2.groups.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn type_stats_and_categories() {
        let root = temp_root("types");
        fs::write(root.join("a.jpg"), vec![0u8; 1000]).unwrap();
        fs::write(root.join("b.JPG"), vec![0u8; 500]).unwrap();
        fs::write(root.join("c.mp4"), vec![0u8; 9000]).unwrap();
        fs::write(root.join("noext"), vec![0u8; 10]).unwrap();
        let r = type_stats(&root, 4, &|| false, &|_| {}).unwrap();
        assert_eq!(r.scanned, 4);
        assert_eq!(r.types[0].ext, "mp4");
        let jpg = r.types.iter().find(|t| t.ext == "jpg").unwrap();
        assert_eq!(
            (jpg.count, jpg.size, jpg.category.as_str()),
            (2, 1500, "image")
        );
        assert_eq!(r.categories[0].category, "video");
        assert_eq!(ext_of("/x/.hidden"), "(none)");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn oldest_and_buckets() {
        let root = temp_root("oldest");
        for i in 0..50 {
            fs::write(root.join(format!("f{i}.bin")), vec![0u8; 10]).unwrap();
        }
        // All files are new: min_age 365d yields none, bucket 30d holds all.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let r = oldest_files(&root, 10, 365, now, 4, &|| false, &|_| {}).unwrap();
        assert_eq!(r.files.len(), 0);
        assert_eq!(r.buckets[0].count, 50);
        // Pretend "now" is 2 years later: all are old, oldest first.
        let r2 = oldest_files(
            &root,
            10,
            365,
            now + 2 * 365 * 86_400,
            4,
            &|| false,
            &|_| {},
        )
        .unwrap();
        assert_eq!(r2.files.len(), 10);
        assert!(r2.files.windows(2).all(|w| w[0].modified <= w[1].modified));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_candidates() {
        let root = temp_root("cleanup");
        fs::create_dir_all(root.join(".cache/app")).unwrap();
        fs::create_dir_all(root.join("empty/sub")).unwrap();
        fs::write(root.join(".cache/app/blob"), vec![0u8; 5000]).unwrap();
        fs::write(root.join("x.tmp"), vec![0u8; 100]).unwrap();
        fs::write(root.join("y.txt~"), vec![0u8; 50]).unwrap();
        fs::write(root.join("zero.bin"), b"").unwrap();
        fs::write(root.join("keep.jpg"), vec![0u8; 999]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("gone"), root.join("broken")).unwrap();
        let r = cleanup_scan(&root, &root.join("no-home"), 4, &|| false, &|_| {}).unwrap();
        let kinds: Vec<&str> = r.items.iter().map(|i| i.kind.as_str()).collect();
        assert!(kinds.contains(&"cache"), "{kinds:?}");
        assert!(kinds.contains(&"temp"));
        assert!(kinds.contains(&"backup"));
        assert!(kinds.contains(&"empty_file"));
        assert!(kinds.contains(&"empty_dir"));
        #[cfg(unix)]
        assert!(kinds.contains(&"broken_link"));
        assert!(!r.items.iter().any(|i| i.path.ends_with("keep.jpg")));
        assert_eq!(r.items[0].size, 5000); // largest first
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_excludes_protected_paths() {
        // Fake home as the scan root: .ssh and .gnupg candidates
        // must never be suggested, .cache still is.
        let root = temp_root("cleanup-protected");
        fs::create_dir_all(root.join(".ssh")).unwrap();
        fs::create_dir_all(root.join(".gnupg")).unwrap();
        fs::create_dir_all(root.join(".cache")).unwrap();
        fs::write(root.join(".ssh/id_rsa.bak"), vec![0u8; 100]).unwrap();
        fs::write(root.join(".ssh/known_hosts.old"), vec![0u8; 100]).unwrap();
        fs::write(root.join(".gnupg/key.tmp"), vec![0u8; 100]).unwrap();
        fs::write(root.join(".cache/blob.tmp"), vec![0u8; 100]).unwrap();
        let r = cleanup_scan(&root, &root, 4, &|| false, &|_| {}).unwrap();
        assert!(
            !r.items.iter().any(|i| i.path.contains("/.ssh/") || i.path.contains("/.gnupg/")),
            "{:?}",
            r.items.iter().map(|i| &i.path).collect::<Vec<_>>()
        );
        assert!(r.items.iter().any(|i| i.path.contains("/.cache/")));
        assert_eq!(r.protected_excluded, 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_collect_and_compare() {
        let root = temp_root("snap");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/f.bin"), vec![0u8; 100]).unwrap();
        fs::write(root.join("a/g.bin"), vec![0u8; 50]).unwrap();
        let s1 = snapshot_collect(&root, 4, &|| false, &|_| {}).unwrap();
        let root_entry = s1
            .dirs
            .iter()
            .find(|d| d.path == root.to_string_lossy())
            .unwrap();
        assert_eq!((root_entry.size, root_entry.files), (150, 2));
        // Grow a/b, delete a/g.bin, add new folder c.
        fs::write(root.join("a/b/f.bin"), vec![0u8; 300]).unwrap();
        fs::remove_file(root.join("a/g.bin")).unwrap();
        fs::create_dir(root.join("c")).unwrap();
        fs::write(root.join("c/h.bin"), vec![0u8; 40]).unwrap();
        let s2 = snapshot_collect(&root, 4, &|| false, &|_| {}).unwrap();
        let diff = compare_snapshots(&s1.dirs, &s2.dirs, 100);
        let ab = diff.iter().find(|d| d.path.ends_with("/a/b")).unwrap();
        assert_eq!((ab.kind.as_str(), ab.delta), ("grown", 200));
        assert!(diff
            .iter()
            .any(|d| d.kind == "new" && d.path.ends_with("/c")));
        // Identical snapshots diff to nothing.
        assert!(compare_snapshots(&s2.dirs, &s2.dirs, 100).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn oldest_progress_reports_batches_not_zero() {
        let root = temp_root("oldest-progress");
        for i in 0..600 {
            fs::write(root.join(format!("f{i}.bin")), b"x").unwrap();
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let reported = std::sync::atomic::AtomicU64::new(0);
        let r = oldest_files(&root, 10, 0, now + 86_400, 4, &|| false, &|batch| {
            reported.fetch_add(batch, Ordering::Relaxed);
        })
        .unwrap();
        assert_eq!(r.scanned, 600);
        assert!(
            reported.load(Ordering::Relaxed) >= 600,
            "progress total {}",
            reported.load(Ordering::Relaxed)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn hardlink_only_is_not_a_duplicate_group() {
        let root = temp_root("hardlink-dup");
        fs::write(root.join("a.bin"), vec![3u8; 5000]).unwrap();
        fs::hard_link(root.join("a.bin"), root.join("b.bin")).unwrap();
        fs::write(root.join("c.bin"), vec![3u8; 5000]).unwrap();
        let r = find_duplicates(&root, 1, 4, &|| false, &|_, _, _| {}).unwrap();
        // a/b share an inode, c is a real copy: wasted = one copy only.
        assert_eq!(r.groups.len(), 1);
        assert_eq!(r.groups[0].wasted, 5000);
        assert_eq!(r.report.hardlink_duplicates, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_symlink_root_and_special_folders() {
        let root = temp_root("snap-edge");
        fs::create_dir_all(root.join("real")).unwrap();
        fs::write(root.join("real/f.bin"), vec![0u8; 100]).unwrap();
        std::os::unix::fs::symlink(root.join("real/f.bin"), root.join("real/link")).unwrap();
        // Folder with only a fifo, folder with only a hard-link dup.
        fs::create_dir_all(root.join("fifo-only")).unwrap();
        std::process::Command::new("mkfifo")
            .arg(root.join("fifo-only/pipe"))
            .status()
            .unwrap();
        fs::create_dir_all(root.join("dup-only")).unwrap();
        fs::hard_link(root.join("real/f.bin"), root.join("dup-only/f.bin")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("root-link")).unwrap();

        // Scan through the symlink root: no ancestors above the root,
        // no bogus entry for the link path itself.
        let s = snapshot_collect(&root.join("root-link"), 4, &|| false, &|_| {}).unwrap();
        let root_str = root.to_string_lossy().to_string();
        assert!(
            s.dirs
                .iter()
                .all(|d| d.path == root_str || std::path::Path::new(&d.path).starts_with(&root)),
            "{:?}",
            s.dirs
        );
        let root_entry = s.dirs.iter().find(|d| d.path == root_str).unwrap();
        // files = counted regular files (1), symlink link size included in size.
        let link_size = fs::symlink_metadata(root.join("real/link")).unwrap().len()
            + fs::symlink_metadata(root.join("root-link")).unwrap().len();
        assert_eq!(root_entry.files, 1);
        assert_eq!(root_entry.size, 100 + link_size);
        assert!(s.dirs.iter().any(|d| d.path.ends_with("/fifo-only")));
        assert!(s.dirs.iter().any(|d| d.path.ends_with("/dup-only")));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn largest_and_oldest_keep_symlink_flag() {
        let root = temp_root("link-flag");
        fs::write(root.join("real.bin"), vec![0u8; 10]).unwrap();
        std::os::unix::fs::symlink(root.join("real.bin"), root.join("link.bin")).unwrap();
        let r = largest_files(&root, 10, 0, 4, &|| false, &|_| {}).unwrap();
        let link = r
            .files
            .iter()
            .find(|f| f.path.ends_with("link.bin"))
            .unwrap();
        assert!(link.is_symlink());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let r2 = oldest_files(&root, 10, 0, now + 86_400, 4, &|| false, &|_| {}).unwrap();
        let link2 = r2
            .files
            .iter()
            .find(|f| f.path.ends_with("link.bin"))
            .unwrap();
        assert!(link2.is_symlink());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_report_carries_skipped_and_unreadable() {
        // Virtual root: snapshot is empty but the skip is in the report.
        if std::path::Path::new("/proc").exists() {
            let s = snapshot_collect(std::path::Path::new("/proc"), 2, &|| false, &|_| {}).unwrap();
            assert_eq!(s.scanned, 0);
            assert_eq!(s.report.skipped_count, 1);
            assert_eq!(s.report.skipped[0].reason, "virtual_fs");
        }
    }
}

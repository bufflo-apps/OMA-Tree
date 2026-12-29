//! v21 extras: SMART disk health, update check, error log,
//! settings backup/restore, PDF report export.
//! None of this touches the v18 scan rules in scan.rs.

use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn downloads() -> PathBuf {
    home().join("Downloads")
}

fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"));
    base.join("oma-tree")
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Run a command with a timeout; returns (success, stdout, stderr).
/// The implementation lives in core_ops: both pipes are drained
/// while the child runs (the old wait-then-read version deadlocked
/// on tools printing more than the pipe buffer).
fn run_timeout(cmd: Command, secs: u64) -> Result<(bool, String, String), String> {
    crate::core_ops::run_timeout(cmd, secs)
}

/// Reserve a unique destination file with O_EXCL and return its
/// path. A broken symlink at the candidate name is taken, never
/// followed, and two exports at once cannot pick the same name.
/// The reserved empty file is overwritten by the caller/tool.
fn unique_dest(dir: &Path, name: &str) -> Result<PathBuf, String> {
    crate::core_ops::create_unique_file(dir, name).map(|(path, _file)| path)
}

fn safe_name(name: &str) -> Result<String, String> {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    let safe = safe.trim_start_matches('.').to_string();
    if safe.is_empty() {
        Err("Invalid file name".into())
    } else {
        Ok(safe)
    }
}

/* ---------------- SMART ---------------- */

#[derive(Serialize)]
pub struct SmartStatus {
    pub device: String,
    pub available: bool,
    pub ok: Option<bool>,
    pub summary: String,
    pub details: String,
}

/// /dev/sda1 -> /dev/sda, /dev/nvme0n1p1 -> /dev/nvme0n1,
/// /dev/mmcblk0p1 -> /dev/mmcblk0. Anything else is passed through.
pub fn parent_device(device: &str) -> String {
    let base = device.rsplit('/').next().unwrap_or(device);
    let parent = if let Some(rest) = base.strip_prefix("nvme") {
        // nvme0n1p1 -> nvme0n1
        match rest.rfind('p') {
            Some(i) if rest[i + 1..].chars().all(|c| c.is_ascii_digit()) && !rest[i + 1..].is_empty() => {
                format!("nvme{}", &rest[..i])
            }
            _ => base.to_string(),
        }
    } else if base.starts_with("mmcblk") {
        match base.rfind('p') {
            Some(i) if base[i + 1..].chars().all(|c| c.is_ascii_digit()) && !base[i + 1..].is_empty() => {
                base[..i].to_string()
            }
            _ => base.to_string(),
        }
    } else if base.starts_with("sd") || base.starts_with("hd") || base.starts_with("vd") || base.starts_with("xvd") {
        base.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
    } else {
        base.to_string()
    };
    if device.starts_with("/dev/") {
        format!("/dev/{parent}")
    } else {
        parent
    }
}

#[tauri::command]
pub async fn smart_status(device: String) -> SmartStatus {
    // spawn_blocking: smartctl can take seconds; a synchronous
    // command would freeze the window for all of it.
    let dev = device.clone();
    tauri::async_runtime::spawn_blocking(move || smart_status_impl(device))
        .await
        .unwrap_or_else(|e| SmartStatus {
            device: dev,
            available: false,
            ok: None,
            summary: format!("smartctl failed: {e}"),
            details: String::new(),
        })
}

fn smart_status_impl(device: String) -> SmartStatus {
    let dev = parent_device(&device);
    let Some(smartctl) = which("smartctl") else {
        return SmartStatus {
            device: dev,
            available: false,
            ok: None,
            summary: "smartctl not installed — install smartmontools to see disk health".into(),
            details: String::new(),
        };
    };
    let mut cmd = Command::new(smartctl);
    cmd.args(["-j", "-H", "-A", &dev]);
    match run_timeout(cmd, 20) {
        Ok((_success, stdout, stderr)) => {
            let text = if stdout.trim().is_empty() { stderr.clone() } else { stdout };
            let json: Option<serde_json::Value> = serde_json::from_str(&text).ok();
            if let Some(j) = json {
                let passed = j
                    .get("smart_status")
                    .and_then(|s| s.get("passed"))
                    .and_then(|p| p.as_bool());
                let mut parts: Vec<String> = Vec::new();
                if let Some(model) = j.get("model_name").and_then(|v| v.as_str()) {
                    parts.push(model.to_string());
                }
                if let Some(t) = j
                    .get("temperature")
                    .and_then(|t| t.get("current"))
                    .and_then(|v| v.as_i64())
                {
                    parts.push(format!("{t}°C"));
                }
                if let Some(h) = j
                    .get("power_on_time")
                    .and_then(|t| t.get("hours"))
                    .and_then(|v| v.as_i64())
                {
                    parts.push(format!("power-on {h} h"));
                }
                // ATA attributes that predict failure.
                if let Some(attrs) = j
                    .get("ata_smart_attributes")
                    .and_then(|a| a.get("table"))
                    .and_then(|t| t.as_array())
                {
                    for a in attrs {
                        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let raw = a
                            .get("raw")
                            .and_then(|r| r.get("value"))
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0);
                        if raw > 0
                            && matches!(
                                name,
                                "Reallocated_Sector_Ct"
                                    | "Current_Pending_Sector"
                                    | "Offline_Uncorrectable"
                                    | "Reported_Uncorrect"
                            )
                        {
                            parts.push(format!("{name}={raw}"));
                        }
                    }
                }
                // NVMe health log.
                if let Some(h) = j.get("nvme_smart_health_information_log") {
                    if let Some(pct) = h.get("percentage_used").and_then(|v| v.as_i64()) {
                        parts.push(format!("wear {pct}%"));
                    }
                    if let Some(errs) = h.get("media_errors").and_then(|v| v.as_i64()) {
                        if errs > 0 {
                            parts.push(format!("media_errors={errs}"));
                        }
                    }
                }
                let summary = match passed {
                    Some(true) => format!("SMART OK{}", if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(" · ")) }),
                    Some(false) => format!("⚠ SMART FAILED{}", if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(" · ")) }),
                    None => {
                        if parts.is_empty() {
                            "SMART status unknown (permission or unsupported device)".into()
                        } else {
                            parts.join(" · ")
                        }
                    }
                };
                SmartStatus {
                    device: dev,
                    available: true,
                    ok: passed,
                    summary,
                    details: text.chars().take(4000).collect(),
                }
            } else {
                let lower = text.to_lowercase();
                let summary = if lower.contains("permission") || lower.contains("operation not permitted") {
                    "SMART needs permission (run with sudo smartctl, or add udev rule)".into()
                } else if lower.contains("passed") {
                    "SMART OK".into()
                } else if lower.contains("failed") {
                    "⚠ SMART FAILED".into()
                } else {
                    "SMART status unknown".into()
                };
                SmartStatus {
                    device: dev,
                    available: true,
                    ok: if lower.contains("passed") { Some(true) } else if lower.contains("failed") { Some(false) } else { None },
                    summary,
                    details: text.chars().take(4000).collect(),
                }
            }
        }
        Err(e) => SmartStatus {
            device: dev,
            available: true,
            ok: None,
            summary: format!("smartctl failed: {e}"),
            details: String::new(),
        },
    }
}

/* ---------------- update check ---------------- */

#[derive(Serialize)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub newer: bool,
    pub notes: String,
    pub download_url: String,
}

pub fn version_newer(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches('v')
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(latest), parse(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Fetch a small JSON/text file the user configured:
/// {"version":"0.23.0","notes":"...","download_url":"https://..."}
/// or plain text with just the version. Never downloads/installs anything.
#[tauri::command]
pub async fn check_update(url: String) -> Result<UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(move || check_update_impl(url))
        .await
        .map_err(|e| e.to_string())?
}

fn check_update_impl(url: String) -> Result<UpdateInfo, String> {
    let url = url.trim().to_string();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Update URL must start with http:// or https://".into());
    }
    let curl = which("curl").ok_or("curl not found")?;
    let mut cmd = Command::new(curl);
    cmd.args(["-fsSL", "--max-time", "10", "--max-filesize", "262144", "--", &url]);
    let (success, stdout, stderr) = run_timeout(cmd, 15)?;
    if !success {
        return Err(format!("Update check failed: {}", stderr.trim()));
    }
    let current = env!("CARGO_PKG_VERSION").to_string();
    let (latest, notes, download_url) =
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(&stdout) {
            (
                j.get("version")
                    .or_else(|| j.get("latest"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches('v')
                    .to_string(),
                j.get("notes").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                j.get("download_url")
                    .or_else(|| j.get("url"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        } else {
            (
                stdout.trim().lines().next().unwrap_or("").trim().trim_start_matches('v').to_string(),
                String::new(),
                String::new(),
            )
        };
    if latest.is_empty() {
        return Err("Update file has no version".into());
    }
    Ok(UpdateInfo {
        newer: version_newer(&latest, &current),
        current,
        latest,
        notes,
        download_url,
    })
}

/* ---------------- error log ---------------- */

fn log_path() -> PathBuf {
    data_dir().join("oma-tree.log")
}

/// Mask the home directory and user name so exported logs do not
/// leak personal paths.
pub fn mask_paths(text: &str) -> String {
    let mut out = text.to_string();
    let home = home().to_string_lossy().to_string();
    if home.len() > 1 {
        out = out.replace(&home, "~");
    }
    if let Ok(user) = std::env::var("USER") {
        if user.len() > 1 {
            out = out.replace(&format!("/home/{user}"), "~");
        }
    }
    out
}

fn now_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[tauri::command]
pub async fn log_append(level: String, message: String) {
    let _ = tauri::async_runtime::spawn_blocking(move || log_append_impl(level, message)).await;
}

fn log_append_impl(level: String, message: String) {
    let dir = data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = log_path();
    // Rotate at 1 MiB, keep one old file.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 1_048_576 {
            let _ = std::fs::rename(&path, dir.join("oma-tree.log.1"));
        }
    }
    let level: String = level.chars().filter(|c| c.is_ascii_alphabetic()).take(10).collect();
    let message: String = message.chars().take(2000).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] {} {}", now_stamp(), level, mask_paths(&message));
    }
}

/// Export the masked log to ~/Downloads. The frontend asks the user
/// for consent before calling this; nothing is sent anywhere.
#[tauri::command]
pub async fn log_export() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(log_export_impl)
        .await
        .map_err(|e| e.to_string())?
}

fn log_export_impl() -> Result<String, String> {
    let path = log_path();
    let content = std::fs::read_to_string(&path).unwrap_or_default();
    let header = format!(
        "OMA-Tree {} error log (paths masked)\nExported with user consent; not sent anywhere automatically.\n\n",
        env!("CARGO_PKG_VERSION")
    );
    let dir = downloads();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = unique_dest(&dir, "omatree-error-log.txt")?;
    std::fs::write(&dest, header + &mask_paths(&content)).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn log_clear() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(log_clear_impl)
        .await
        .map_err(|e| e.to_string())?
}

fn log_clear_impl() -> Result<(), String> {
    let path = log_path();
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/* ---------------- settings backup / restore ---------------- */

#[tauri::command]
pub async fn settings_backup(content: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || settings_backup_impl(content))
        .await
        .map_err(|e| e.to_string())?
}

fn settings_backup_impl(content: String) -> Result<String, String> {
    // Validate the structure before writing so a broken backup is
    // never saved (per-key values are validated by the frontend).
    crate::core_ops::validate_settings_json(&content)?;
    let dir = downloads();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = unique_dest(&dir, "omatree-settings.json")?;
    std::fs::write(&dest, content).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn settings_backups() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(settings_backups_impl)
        .await
        .unwrap_or_default()
}

fn settings_backups_impl() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(downloads()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("omatree-settings") && name.ends_with(".json") {
                out.push(name);
            }
        }
    }
    out.sort();
    out.reverse();
    out
}

#[tauri::command]
pub async fn settings_restore(name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || settings_restore_impl(name))
        .await
        .map_err(|e| e.to_string())?
}

fn settings_restore_impl(name: String) -> Result<String, String> {
    let name = safe_name(&name)?;
    if !name.starts_with("omatree-settings") || !name.ends_with(".json") {
        return Err("Not an OMA-Tree settings backup".into());
    }
    let content = std::fs::read_to_string(downloads().join(&name)).map_err(|e| e.to_string())?;
    // Refuse a file that is not a settings object at all; the
    // frontend then validates each value and keeps the valid ones.
    crate::core_ops::validate_settings_json(&content)?;
    Ok(content)
}

/* ---------------- PDF report ---------------- */

#[derive(Serialize)]
pub struct PdfResult {
    pub path: String,
    pub method: String,
}

fn html_to_text(html: &str) -> Vec<String> {
    let mut text = String::new();
    let mut chars = html.chars().peekable();
    // Content of head/style/script is not report text. The old
    // version kept the CSS, so the built-in PDF started with the
    // stylesheet instead of the report.
    let mut skip_depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                let tag: String = chars.by_ref().take_while(|&x| x != '>').collect();
                let closing = tag.trim_start().starts_with('/');
                let t = tag
                    .trim()
                    .trim_start_matches('/')
                    .to_lowercase();
                let name = t.split_whitespace().next().unwrap_or("");
                if matches!(name, "head" | "style" | "script") {
                    if closing {
                        skip_depth = skip_depth.saturating_sub(1);
                    } else if !t.ends_with('/') {
                        skip_depth += 1;
                    }
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                if matches!(name, "tr" | "h1" | "h2" | "p" | "br" | "li" | "div" | "table") {
                    text.push('\n');
                } else if matches!(name, "td" | "th") {
                    text.push('\t');
                }
            }
            '&' if skip_depth == 0 => {
                // Only consume a real entity (&name; / &#123;). A bare
                // '&' in text used to swallow everything up to the
                // next ';'.
                let mut lookahead = String::new();
                while lookahead.len() <= 10 {
                    match chars.peek() {
                        Some(&next) if next.is_ascii_alphanumeric() || next == '#' => {
                            lookahead.push(next);
                            chars.next();
                        }
                        _ => break,
                    }
                }
                if !lookahead.is_empty() && chars.peek() == Some(&';') {
                    chars.next();
                    text.push_str(match lookahead.as_str() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "#39" | "apos" => "'",
                        "nbsp" => " ",
                        _ => "",
                    });
                } else {
                    text.push('&');
                    text.push_str(&lookahead);
                }
            }
            _ if skip_depth == 0 => text.push(c),
            _ => {}
        }
    }
    text.lines()
        .map(|l| l.split('\t').map(|c| c.trim()).filter(|c| !c.is_empty()).collect::<Vec<_>>().join("  |  "))
        .filter(|l| !l.is_empty())
        .collect()
}

/// Minimal built-in PDF writer (Helvetica). Used only when no external
/// HTML->PDF tool exists; non-Latin characters become '?' there, which
/// is why external tools are tried first.
fn write_simple_pdf(path: &Path, lines: &[String]) -> Result<(), String> {
    const PER_PAGE: usize = 48;
    // Expand wrapped lines first so paging counts printed lines.
    let wrapped: Vec<String> = lines
        .iter()
        .flat_map(|line| {
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                vec![String::new()]
            } else {
                chars
                    .chunks(110)
                    .map(|chunk| chunk.iter().collect::<String>())
                    .collect()
            }
        })
        .collect();
    let pages: Vec<&[String]> = if wrapped.is_empty() {
        vec![&[]]
    } else {
        wrapped.chunks(PER_PAGE).collect()
    };
    let esc = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_ascii() && !c.is_control() { c } else { '?' })
            .collect::<String>()
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    };
    // Object layout: 1 catalog, 2 pages, 3 font, then per page: page+content.
    let mut objects: Vec<String> = Vec::new();
    let page_ids: Vec<usize> = (0..pages.len()).map(|i| 4 + i * 2).collect();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    objects.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        page_ids.iter().map(|i| format!("{i} 0 R")).collect::<Vec<_>>().join(" "),
        pages.len()
    ));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for (i, page) in pages.iter().enumerate() {
        let content_id = 5 + i * 2;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {content_id} 0 R /Resources << /Font << /F1 3 0 R >> >> >>"
        ));
        let mut stream = String::from("BT /F1 10 Tf 40 800 Td 14 TL\n");
        for line in page.iter() {
            stream.push_str(&format!("({}) Tj T*\n", esc(line)));
        }
        stream.push_str("ET");
        objects.push(format!("<< /Length {} >>\nstream\n{}\nendstream", stream.len(), stream));
    }
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    let xref = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for off in &offsets {
        pdf.push_str(&format!("{off:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    std::fs::write(path, pdf).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn export_pdf(name: String, html: String) -> Result<PdfResult, String> {
    // PDF tools can run for a minute; never on the main thread.
    tauri::async_runtime::spawn_blocking(move || export_pdf_impl(name, html))
        .await
        .map_err(|e| e.to_string())?
}

fn export_pdf_impl(name: String, html: String) -> Result<PdfResult, String> {
    let name = safe_name(&name)?;
    let name = if name.ends_with(".pdf") { name } else { format!("{name}.pdf") };
    let dir = downloads();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = unique_dest(&dir, &name)?;
    // Unique per call: a fixed per-process name let two overlapping
    // exports overwrite each other's HTML.
    static PDF_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = PDF_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_html = std::env::temp_dir().join(format!(
        "omatree-report-{}-{stamp}-{seq}.html",
        std::process::id()
    ));
    std::fs::write(&tmp_html, &html).map_err(|e| e.to_string())?;

    // 1) Chromium headless (keeps Korean text and styling).
    for browser in ["chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "brave"] {
        if let Some(bin) = which(browser) {
            let mut cmd = Command::new(bin);
            cmd.args([
                "--headless",
                "--disable-gpu",
                "--no-sandbox",
                &format!("--print-to-pdf={}", dest.to_string_lossy()),
                &format!("file://{}", tmp_html.to_string_lossy()),
            ]);
            if let Ok((true, _, _)) = run_timeout(cmd, 60) {
                if std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
                    let _ = std::fs::remove_file(&tmp_html);
                    return Ok(PdfResult { path: dest.to_string_lossy().to_string(), method: browser.into() });
                }
            }
        }
    }
    // 2) wkhtmltopdf / weasyprint.
    if let Some(bin) = which("wkhtmltopdf") {
        let mut cmd = Command::new(bin);
        cmd.arg(&tmp_html).arg(&dest);
        if let Ok((true, _, _)) = run_timeout(cmd, 60) {
            if std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
                let _ = std::fs::remove_file(&tmp_html);
                return Ok(PdfResult { path: dest.to_string_lossy().to_string(), method: "wkhtmltopdf".into() });
            }
        }
    }
    if let Some(bin) = which("weasyprint") {
        let mut cmd = Command::new(bin);
        cmd.arg(&tmp_html).arg(&dest);
        if let Ok((true, _, _)) = run_timeout(cmd, 60) {
            if std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
                let _ = std::fs::remove_file(&tmp_html);
                return Ok(PdfResult { path: dest.to_string_lossy().to_string(), method: "weasyprint".into() });
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_html);
    // 3) Built-in writer.
    let lines = html_to_text(&html);
    write_simple_pdf(&dest, &lines)?;
    Ok(PdfResult {
        path: dest.to_string_lossy().to_string(),
        method: "built-in (install chromium or wkhtmltopdf for full Korean/styling)".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests that read/mutate $HOME must not run concurrently.
    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn parent_devices() {
        assert_eq!(parent_device("/dev/sda1"), "/dev/sda");
        assert_eq!(parent_device("/dev/nvme0n1p2"), "/dev/nvme0n1");
        assert_eq!(parent_device("/dev/mmcblk0p1"), "/dev/mmcblk0");
        assert_eq!(parent_device("/dev/sdb"), "/dev/sdb");
    }

    #[test]
    fn version_compare() {
        assert!(version_newer("0.23.0", "0.22.0"));
        assert!(version_newer("v1.0.0", "0.23.0"));
        assert!(!version_newer("0.23.0", "0.23.0"));
        assert!(!version_newer("0.22.9", "0.23.0"));
    }

    #[test]
    fn masking() {
        let _guard = HOME_LOCK.lock().unwrap();
        let home = home().to_string_lossy().to_string();
        let masked = mask_paths(&format!("error at {home}/secret/file.txt"));
        assert!(!masked.contains(&home));
        assert!(masked.contains("~/secret/file.txt"));
    }

    #[test]
    fn simple_pdf_is_valid() {
        let dir = std::env::temp_dir().join("omatree-pdf-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pdf");
        let lines: Vec<String> = (0..120).map(|i| format!("row {i} /home/x (test)")).collect();
        write_simple_pdf(&path, &lines).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert!(data.starts_with(b"%PDF-1.4"));
        assert!(data.windows(5).any(|w| w == b"%%EOF"));
    }

    #[test]
    fn html_text_skips_head_style_and_keeps_bare_ampersand() {
        let html = "<html><head><title>T</title><style>body{color:red}</style></head>                    <body><h1>Report</h1><p>a & b; c &amp; d</p>                    <table><tr><td>x</td><td>1</td></tr></table></body></html>";
        let lines = html_to_text(html);
        assert_eq!(
            lines,
            vec![
                "Report".to_string(),
                "a & b; c & d".to_string(),
                "x  |  1".to_string()
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn unique_dest_treats_broken_symlink_as_taken() {
        let dir = std::env::temp_dir().join(format!("omatree-unique-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(dir.join("gone-target"), dir.join("report.csv")).unwrap();
        assert_eq!(unique_dest(&dir, "report.csv").unwrap(), dir.join("report-2.csv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn simple_pdf_wraps_long_lines() {
        let dir = std::env::temp_dir().join("omatree-pdf-wrap-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pdf");
        let long = format!("{}TAILMARKER", "a".repeat(200));
        write_simple_pdf(&path, &[long]).unwrap();
        let data = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).to_string();
        assert!(data.contains("TAILMARKER"), "long line tail was cut off");
    }

    #[test]
    fn export_pdf_writes_a_real_pdf_without_css_text() {
        let _guard = HOME_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("omatree-pdf-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &dir);
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Report</title>                    <style>body{font-family:sans-serif}</style></head><body><h1>Report</h1>                    <table><tr><th>name</th><th>size</th></tr>                    <tr><td>file-a.txt</td><td>123</td></tr></table></body></html>";
        let result = export_pdf_impl("omatree-report.pdf".into(), html.into());
        // A second export must not overwrite the first.
        let result2 = export_pdf_impl("omatree-report.pdf".into(), html.into());
        match old_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        let r = result.unwrap();
        let r2 = result2.unwrap();
        assert_ne!(r.path, r2.path);
        let data = std::fs::read(&r.path).unwrap();
        assert!(data.starts_with(b"%PDF-"), "method={}", r.method);
        assert!(data.len() > 200);
        if r.method.starts_with("built-in") {
            let text = String::from_utf8_lossy(&data);
            assert!(text.contains("file-a.txt"), "{text}");
            assert!(!text.contains("font-family"), "CSS leaked into PDF: {text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn html_text() {
        let lines = html_to_text("<h1>Title</h1><table><tr><td>a</td><td>1</td></tr></table>");
        assert_eq!(lines, vec!["Title".to_string(), "a  |  1".to_string()]);
    }
}

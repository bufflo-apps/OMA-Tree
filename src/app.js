/* ===== Common progress status window (2026-12-23, all Bufflo/OMA apps) =====
   Fixed cute panel: job name, current item, % + bar, done/total count,
   elapsed time. Completion stays with a Close button (auto-hides after 8s);
   errors stay until closed. Unknown total = animated indeterminate bar,
   never a fake %. Background jobs (folder-size calc, auto index refresh)
   never overwrite a foreground job or a completion/error notice. */
const OMAProgress = (() => {
  let box = null, cur = null, bg = null, tick = null, autoHide = null;
  const ko = () => (document.documentElement.lang || "").startsWith("ko");
  const L = () => ko()
    ? { done: "완료 ✔", error: "오류", close: "닫기", elapsed: "경과", working: "작업 중…" }
    : { done: "Done ✔", error: "Error", close: "Close", elapsed: "elapsed", working: "Working…" };
  function ensure() {
    if (box) return box;
    box = document.createElement("div");
    box.className = "oma-prog"; box.hidden = true;
    box.setAttribute("role", "status"); box.setAttribute("aria-live", "polite");
    box.innerHTML = '<div class="oma-prog-head"><span class="oma-prog-title"></span>' +
      '<button type="button" class="oma-prog-close"></button></div>' +
      '<div class="oma-prog-current"></div>' +
      '<div class="oma-prog-bar"><div class="oma-prog-fill"></div></div>' +
      '<div class="oma-prog-meta"></div>';
    box.querySelector(".oma-prog-close").onclick = () => dismiss();
    document.body.appendChild(box);
    return box;
  }
  const fmtElapsed = (ms) => {
    const s = Math.max(0, Math.round(ms / 1000));
    return s < 60 ? s + "s" : Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");
  };
  function render() {
    if (!cur) { if (box) box.hidden = true; return; }
    ensure(); box.hidden = false;
    box.className = "oma-prog" + (cur.mode === "done" ? " is-done" : cur.mode === "error" ? " is-error" : "");
    box.querySelector(".oma-prog-title").textContent =
      (cur.mode === "done" ? L().done + " · " : cur.mode === "error" ? L().error + " · " : "") + cur.title;
    box.querySelector(".oma-prog-current").textContent = cur.current || "";
    const fill = box.querySelector(".oma-prog-fill");
    const pct = cur.mode === "done" ? 100
      : (cur.total > 0 && cur.done != null) ? Math.min(100, Math.round(cur.done * 100 / cur.total)) : null;
    fill.className = "oma-prog-fill" + (pct == null && cur.mode === "run" ? " indeterminate" : "");
    fill.style.width = pct == null ? "" : pct + "%";
    const parts = [];
    if (cur.total > 0) parts.push((cur.done || 0) + " / " + cur.total);
    else if (cur.done != null && cur.done > 0) parts.push(String(cur.done));
    if (pct != null && cur.mode === "run") parts.push(pct + "%");
    if (cur.mode === "run") parts.push(L().working);
    parts.push(L().elapsed + " " + fmtElapsed((cur.finishedAt || Date.now()) - cur.startedAt));
    box.querySelector(".oma-prog-meta").textContent = parts.join(" · ");
    const btn = box.querySelector(".oma-prog-close");
    btn.textContent = "✕ " + L().close;
    btn.hidden = cur.mode === "run";
  }
  function armTick() {
    if (tick) return;
    tick = setInterval(() => { if (cur && cur.mode === "run") render(); }, 500);
  }
  function dismiss() {
    cur = null; clearTimeout(autoHide);
    if (bg && bg.mode === "run") { cur = bg; bg = null; }
    render();
  }
  function finish(job, mode, msg) {
    job.mode = mode; job.finishedAt = Date.now();
    if (msg) job.current = String(msg);
    if (mode === "done" && job.total > 0) job.done = job.total;
    if (bg === job) bg = null;
    if (cur === job) {
      render(); clearTimeout(autoHide);
      if (mode === "done") autoHide = setTimeout(dismiss, 8000);
    } else if (!cur) { cur = job; finish(job, mode, msg); }
    // else: a foreground notice is showing; this background result is
    // dropped rather than overwriting it (status bar still has the text).
  }
  function start(title, opts = {}) {
    const job = { title: String(title || ""), current: opts.current || "",
      done: opts.done != null ? opts.done : (opts.total > 0 ? 0 : null),
      total: opts.total || 0, mode: "run", startedAt: Date.now(), finishedAt: 0,
      background: !!opts.background };
    if (job.background && cur) { bg = job; }
    else { cur = job; clearTimeout(autoHide); render(); }
    armTick();
    return {
      update(done, total, current) {
        if (done != null) job.done = done;
        if (total != null) job.total = total;
        if (current != null) job.current = String(current);
        if (cur === job) render();
      },
      setTitle(t2) { job.title = String(t2); if (cur === job) render(); },
      done(msg) { finish(job, "done", msg); },
      error(msg) { finish(job, "error", msg); },
      hide() { if (bg === job) bg = null; if (cur === job) dismiss(); },
    };
  }
  async function wrap(title, fn, opts = {}) {
    const h = start(title, opts);
    try {
      const r = await fn(h);
      h.done(typeof opts.doneMsg === "function" ? opts.doneMsg(r) : opts.doneMsg);
      return r;
    } catch (e) { h.error(String(e)); throw e; }
  }
  return { start, wrap,
    update(d, t2, c) { if (cur && cur.mode === "run") { if (d != null) cur.done = d; if (t2 != null) cur.total = t2; if (c != null) cur.current = String(c); render(); } },
    done(msg) { if (cur) finish(cur, "done", msg); else { const h = start(msg || L().done); h.done(msg); } },
    error(msg) { if (cur) finish(cur, "error", msg); else { const h = start(L().error); h.error(msg); } },
    hide() { dismiss(); },
    isRunning() { return !!(cur && cur.mode === "run"); } };
})();
const { invoke } = window.__TAURI__.core;
/* v23: saved settings are validated before use. A broken value
   (bad JSON bookmarks, unknown language/theme, non-string restore
   values) used to throw during startup and leave a blank window.
   Now each value falls back to its default, the broken original is
   left untouched in storage, and the user is told. */
const settingsWarnings = [];
function storageGet(k){ try{ return localStorage.getItem(k); }catch{ return null; } }
function storageSet(k, v){
  try{ localStorage.setItem(k, v); return true; }
  catch(err){ settingsWarnings.push(k); return false; }
}
/* settings-validation:start */
function parseBookmarksValue(raw){
  if (raw == null || raw === '') return [];
  let parsed;
  try{ parsed = JSON.parse(raw); }catch{ return null; }
  if (!Array.isArray(parsed)) return null;
  const out = [];
  for (const item of parsed){
    if (typeof item !== 'string' || !item || item.length > 4096) return null;
    if (!out.includes(item)) out.push(item);
    if (out.length > 10000) return null;
  }
  return out;
}
function validateSettingValue(key, value){
  if (typeof value !== 'string' || value.length > 65536) return null;
  const themes = ['dark-green','navy','dark-gray','caramel','light-gray','slate'];
  const themeMigration = {'dark-red':'dark-gray', sage:'light-gray'};
  switch(key){
    case 'bufflotree-lang': case 'bufflodisk-lang':
      return (value === 'en' || value === 'ko') ? value : null;
    case 'bufflotree-bookmarks': case 'bufflodisk-bookmarks': {
      const list = parseBookmarksValue(value);
      return list === null ? null : JSON.stringify(list);
    }
    case 'bufflotree-view':
      return (value === 'list' || value === 'treemap') ? value : null;
    case 'bufflotree-theme': {
      const migrated = themeMigration[value] || value;
      return themes.includes(migrated) ? migrated : null;
    }
    case 'bufflotree-update-url': {
      if (value === '') return value;
      try{
        const u = new URL(value);
        return (u.protocol === 'http:' || u.protocol === 'https:') ? value : null;
      }catch{ return null; }
    }
    case 'bufflotree-update-on-start':
      return (value === '0' || value === '1') ? value : null;
    default:
      // Unknown OMA-Tree keys from a newer version: keep plain
      // string values, they are ignored by this version.
      return (key.startsWith('bufflotree-') || key.startsWith('bufflodisk-')) ? value : null;
  }
}
function validateSettingsData(data){
  if (!data || typeof data !== 'object' || Array.isArray(data)) return null;
  const raw = data.settings;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const settings = {}, skipped = [];
  for (const [k, v] of Object.entries(raw)){
    const valid = validateSettingValue(k, v);
    if (valid === null) skipped.push(k);
    else settings[k] = valid;
  }
  return { settings, skipped };
}
/* settings-validation:end */
/* dup-keep-one:start */
function dupGroupFullyChecked(group, checked){
  return !!group && Array.isArray(group.files) && group.files.length > 0 &&
    group.files.every(f => checked.has(f));
}
function enforceDupKeepOne(groups, checked){
  const kept = [];
  for (const g of groups || []){
    if (dupGroupFullyChecked(g, checked)){
      checked.delete(g.files[0]);
      kept.push(g.files[0]);
    }
  }
  return kept;
}
/* dup-keep-one:end */
function openPath(path){
  invoke('open_path', {path}).catch(err=>{
    $('status').textContent = String(err);
    OMAProgress.error(String(err));
    logError('open: ' + err);
  });
}
const T = {
  en:{home:'Home',go:'Go',calc:'Folder sizes',hidden:'Hidden',newFolder:'New folder',bookmark:'Bookmark',
    cut:'Cut',paste:'Paste',rename:'Rename',del:'Delete',open:'Open',places:'Places',bookmarks:'Bookmarks',
    folders:'Folders',name:'Name',size:'Size',files:'Files',modified:'Modified',items:'items',total:'known total',
    calculating:'calculating sizes…',newFolderPrompt:'New folder name:',renamePrompt:'New name:',
    confirmDelete:p=>`Move to Trash?\n${p}\n\nOK = Trash · Cancel = keep`,
    confirmPermanent:p=>`Permanently delete? This cannot be undone.\n${p}`,
    cutInfo:n=>`✂ ${n} item(s) cut — open a folder and Paste`,
    moved:'Moved',deleted:'Moved to Trash',created:'Folder created',renamed:'Renamed',
    noBookmarks:'(none — ★ Bookmark adds current folder)',selectFirst:'Select an item first',
    dropHere:'Drop to move here',openFolder:'Open folder',addBookmark:'★ Add bookmark',removeBookmark:'Remove bookmark',
    disks:'Disks',free:'free',ofTotal:'of',used:'used',totalLbl:'total',
    reservedRow:'Reserved space (filesystem)',diffRow:'Not in list (skipped mounts · unreadable · deleted-open files · FS metadata)',
    overlapRow:'Overlap/compression difference (list larger than used)',pctOfUsed:'% of disk used',reconciled:(known,diff,used)=>`known ${known} + difference ${diff} = used ${used}`,
    rescan:'Rescan',rescanning:'Rescanning…',rescanned:'Rescanned — cache cleared',
    openExternal:'Open in file manager',expand:'▶ Expand',collapse:'▼ Collapse',
    newFolderInside:'📁＋ New folder inside',pasteHere:'📋 Paste here',pasteEmpty:'📋 Paste here (nothing cut)',
    cutMove:'✂ Cut (move)',copyPath:'Copy path',copied:'Path copied',
    deletePermanent:'🗑 Delete permanently…',listView:'List',treemapView:'TreeMap',
    treemapHint:'TreeMap: tile area = size, largest first. Double-click a folder to open it.',
    themeDark:'Dark',themeCalm:'Calm',themeNames:{'dark-green':'Dark Green',navy:'Navy','dark-gray':'Dark Gray',caramel:'Cafe Caramel','light-gray':'Light Gray',slate:'Slate Blue'},
    moreItems:n=>`+${n} more (see List view)`,emptyFolder:'(empty folder)',protectedNote:'Protected folder — rename/move/delete disabled',shortcutNote:'Shortcut/mount — rename/move/delete disabled',
    largest:'Largest',duplicates:'Duplicates',exportLbl:'Export',filterPh:'🔎 Filter',
    analysis:'Analysis',info:'Info',minSize:'Min size',showN:'Show',cancel:'Cancel',close:'Close',
    selectExtras:'Select extras',trashSelected:'Trash selected',
    mLargest:'Largest files…',mDuplicates:'Duplicate files…',mExport:'Export list (CSV)',
    mReportHtml:'Report (HTML)',mReportPdf:'Report (PDF)',mSmart:'Disk health (SMART)…',
    mCheckUpdate:'Check for updates…',mUpdateSettings:'Update settings…',
    mExportLog:'Export error log…',mSettingsBackup:'Back up settings',mSettingsRestore:'Restore settings…',
    smartTitle:'Disk health (SMART)',smartNone:'No disks found.',
    updateUrlPrompt:'Update check URL (JSON with {"version":"0.23.0"} or plain version text). Empty = off:',
    updateOnStartPrompt:'Check for updates at startup? OK = yes, Cancel = no',
    updateNoUrl:'No update URL set. Use Tools > Update settings first.',
    updateLatest:(c,l)=>`You have the latest version (${c}, latest ${l}).`,
    updateNewer:(c,l,notes,url)=>`New version ${l} is available (current ${c}).${notes?'\n\n'+notes:''}${url?'\n\nDownload: '+url:''}\n\nNothing is installed automatically.`,
    updateFailed:e=>`Update check failed: ${e}`,
    logConsent:'Export the error log to Downloads?\nHome paths are masked. The file is NOT sent anywhere — you decide whether to share it.',
    logExported:p=>`Error log exported: ${p}`,settingsBackedUp:p=>`Settings backed up: ${p}`,
    settingsNoBackup:'No settings backup found in Downloads (omatree-settings*.json).',
    settingsPick:list=>`Type the backup number to restore:\n${list}`,
    settingsRestored:'Settings restored. Restart OMA-Tree to apply everything.',
    settingsInvalid:'That file is not a valid OMA-Tree settings backup — nothing was changed.',
    settingsSkipped:list=>`Skipped invalid setting(s): ${list}`,
    settingsCorrupt:list=>`Saved setting(s) were broken and defaults are in use (originals kept): ${list}`,
    dupKeepOne:list=>`At least one copy in each duplicate group must be kept. Kept:\n${list}`,
    protectedExcluded:n=>`🛡 ${n} protected system/credential item(s) excluded`,
    morePaths:n=>`… and ${n} more path(s)`, 
    reportTitle:'OMA-Tree report',generated:'Generated',folder:'Folder',rows:'Rows',
    pdfDone:(p,m)=>`PDF exported: ${p} (${m})`,
    scanningFiles:'Scanning files…',sampleHash:'Sample hashing',fullHash:'Full hashing',
    largestDone:(n,scanned,total)=>`${n} largest · scanned ${scanned} files · total ${total}`,
    dupDone:(g,wasted,scanned,cand)=>`${g} duplicate group(s) · wasted ${wasted} · scanned ${scanned} files · ${cand} candidates`,
    dupGroup:(n,size,wasted)=>`${n} copies · ${size} each · wasted ${wasted}`,
    truncatedNote:'(truncated — narrow the folder or raise min size)',
    exported:path=>`Exported: ${path}`,noResults:'No results yet — run Largest or Duplicates.',
    analysisCancelled:'Analysis cancelled',
    types:'Types',oldest:'Oldest',cleanup:'Cleanup',snapshots:'Snapshots',
    mTypes:'File types…',mOldest:'Oldest files…',mCleanup:'Cleanup…',mSnapshot:'Scan snapshots…',
    olderThan:'Older than',saveScan:'Save scan',compareNow:'Compare with now',
    catNames:{image:'Images',video:'Video',audio:'Audio',document:'Documents',archive:'Archives',code:'Code',program:'Programs',other:'Other'},
    typesDone:(n,scanned,total)=>`${n} file types · scanned ${scanned} files · total ${total}`,
    oldestDone:(n,scanned,total)=>`${n} oldest · scanned ${scanned} files · total ${total}`,
    ageBuckets:{'30d':'<30d','180d':'30–180d','1y':'180d–1y','3y':'1–3y',old:'>3y',unknown:'unknown date'},
    ageDays:d=>`${d} days old`,
    cleanupKinds:{cache:'Cache',temp:'Temp files',backup:'Backups',empty_file:'Empty files',empty_dir:'Empty folders',broken_link:'Broken links'},
    cleanupDone:(n,size,scanned)=>`${n} cleanup candidates · ${size} reclaimable · scanned ${scanned} files`,
    selectAll:'Select all',
    snapNone:'No saved scans yet — Save scan stores this folder, Compare shows what grew/shrank since.',
    snapSaved:(name,total)=>`Saved scan: ${name} · ${total}`,
    snapCompareDone:(changed,oldTotal,newTotal,when)=>`${changed} changed folder(s) since ${when} · ${oldTotal} → ${newTotal}`,
    snapKinds:{grown:'grown',shrunk:'shrunk',new:'new',deleted:'deleted'},
    snapDeleted:'Snapshot deleted',
    unreadable:n=>`⚠ ${n} unreadable folder(s)`,skippedMounts:n=>`⏭ ${n} skipped mount(s) (virtual/other disk/NFS/tmpfs/snap — open it directly to calculate)`,
    hardlinkDup:n=>`${n} hard-link duplicate(s) counted once`,symlinks:n=>`${n} symlink(s) not followed`,
    skipReasons:{virtual_fs:'virtual FS',nfs:'NFS',tmpfs:'tmpfs',snap:'snap',other_mount:'other mount',other_filesystem:'other filesystem',duplicate_root:'same folder as another row',cycle:'cycle',unreadable:'unreadable'},
    menuFile:'File',menuEdit:'Edit',menuTools:'Tools',menuHelp:'Help',mBookmark:'Bookmark current folder',
    mOpen:'Open selected',mHiddenFiles:'Hidden files',mViewList:'List view',mViewTree:'TreeMap view',
    mRescanDisks:'Rescan disks & folders',mHelp:'How it works',mAbout:'About OMA-Tree',
    helpText:'OMA-Tree — fast explorer + folder-size TreeMap.\n\n• Left: disks (free/used/total), places, bookmarks, folder tree.\n• The row above the list: ← → ↑ Home, path input + Go, and the current disk free space.\n• Folder sizes calculate in the background; Rescan (F5) clears the cache and re-reads disks.\n• Move: drag & drop, or Cut (Ctrl+X) + Paste (Ctrl+V). Rename F2, Delete = Trash, Shift+Delete = permanent.\n• TreeMap view: tile area = size, largest first.\n• Largest / Duplicates / Export in the toolbar; folder sizes scan in parallel and are cached between sessions.\n• Top right: 한국어 ON/OFF toggle and 🎨 theme.',
    aboutText:'OMA-Tree v0.23.0 (omatree-v23)\nFast file explorer + folder-size TreeMap, split from BuffloBox.'},
  ko:{home:'홈',go:'이동',calc:'폴더 용량',hidden:'숨김',newFolder:'새 폴더',bookmark:'북마크',
    cut:'잘라내기',paste:'붙여넣기',rename:'이름변경',del:'삭제',open:'열기',places:'장소',bookmarks:'북마크',
    folders:'폴더 트리',name:'이름',size:'크기',files:'파일',modified:'수정일',items:'개',total:'확인된 합계',
    calculating:'용량 계산 중…',newFolderPrompt:'새 폴더 이름:',renamePrompt:'새 이름:',
    confirmDelete:p=>`휴지통으로 보낼까요?\n${p}\n\n확인 = 휴지통 · 취소 = 유지`,
    confirmPermanent:p=>`영구 삭제할까요? 되돌릴 수 없어요.\n${p}`,
    cutInfo:n=>`✂ ${n}개 잘라냄 — 폴더 열고 붙여넣기`,
    moved:'이동했어요',deleted:'휴지통으로 보냈어요',created:'폴더를 만들었어요',renamed:'이름을 바꿨어요',
    noBookmarks:'(없음 — ★ 북마크로 현재 폴더 추가)',selectFirst:'먼저 항목을 선택하세요',
    dropHere:'놓으면 여기로 이동',openFolder:'폴더 열기',addBookmark:'★ 북마크 추가',removeBookmark:'북마크 삭제',
    disks:'디스크',free:'남은 용량',ofTotal:'/',used:'사용',totalLbl:'전체',
    reservedRow:'예약 공간 (파일시스템)',diffRow:'목록에 없음 (제외 마운트·읽을 수 없음·삭제된 열린 파일·FS 메타데이터)',
    overlapRow:'겹침·압축 차이 (목록이 사용량보다 큼)',pctOfUsed:'사용량 기준 %',reconciled:(known,diff,used)=>`확인된 합계 ${known} + 차이 ${diff} = 사용 ${used}`,
    rescan:'재스캔',rescanning:'재스캔 중…',rescanned:'재스캔했어요 — 캐시 비움',
    openExternal:'시스템 탐색기로 열기',expand:'▶ 펼치기',collapse:'▼ 접기',
    newFolderInside:'📁＋ 안에 새 폴더',pasteHere:'📋 여기에 붙여넣기',pasteEmpty:'📋 여기에 붙여넣기 (잘라낸 것 없음)',
    cutMove:'✂ 잘라내기 (이동)',copyPath:'경로 복사',copied:'경로를 복사했어요',
    deletePermanent:'🗑 영구 삭제…',listView:'목록',treemapView:'TreeMap',
    treemapHint:'TreeMap: 타일 넓이 = 용량, 큰 것부터 앞쪽. 폴더는 더블클릭으로 열기.',
    themeDark:'어두운',themeCalm:'차분한',themeNames:{'dark-green':'다크그린',navy:'곤색','dark-gray':'다크그레이',caramel:'카페 카라멜','light-gray':'연한그레이',slate:'슬레이트 블루'},
    moreItems:n=>`+${n}개 더 (목록 보기에서 확인)`,emptyFolder:'(빈 폴더)',protectedNote:'보호된 폴더 — 이름변경·이동·삭제 불가',shortcutNote:'바로가기/마운트 — 이름변경·이동·삭제 불가',
    largest:'큰 파일',duplicates:'중복 파일',exportLbl:'내보내기',filterPh:'🔎 필터',
    analysis:'분석',info:'정보',minSize:'최소 크기',showN:'표시',cancel:'취소',close:'닫기',
    selectExtras:'여분 선택',trashSelected:'선택 휴지통',
    mLargest:'큰 파일 찾기…',mDuplicates:'중복 파일 찾기…',mExport:'목록 내보내기 (CSV)',
    mReportHtml:'보고서 (HTML)',mReportPdf:'보고서 (PDF)',mSmart:'디스크 건강 (SMART)…',
    mCheckUpdate:'업데이트 확인…',mUpdateSettings:'업데이트 설정…',
    mExportLog:'오류 로그 내보내기…',mSettingsBackup:'설정 백업',mSettingsRestore:'설정 복원…',
    smartTitle:'디스크 건강 (SMART)',smartNone:'디스크가 없습니다.',
    updateUrlPrompt:'업데이트 확인 주소 ({"version":"0.23.0"} JSON 또는 버전 텍스트). 비우면 끔:',
    updateOnStartPrompt:'시작할 때 업데이트를 확인할까요? 확인 = 예, 취소 = 아니요',
    updateNoUrl:'업데이트 주소가 없습니다. 도구 > 업데이트 설정에서 먼저 정하세요.',
    updateLatest:(c,l)=>`최신 버전입니다 (현재 ${c}, 최신 ${l}).`,
    updateNewer:(c,l,notes,url)=>`새 버전 ${l}이 있습니다 (현재 ${c}).${notes?'\n\n'+notes:''}${url?'\n\n받기: '+url:''}\n\n자동으로 설치하지 않습니다.`,
    updateFailed:e=>`업데이트 확인 실패: ${e}`,
    logConsent:'오류 로그를 다운로드 폴더로 내보낼까요?\n홈 경로는 가려집니다. 파일은 어디로도 보내지 않으며, 공유 여부는 직접 정하세요.',
    logExported:p=>`오류 로그를 내보냈어요: ${p}`,settingsBackedUp:p=>`설정을 백업했어요: ${p}`,
    settingsNoBackup:'다운로드 폴더에 설정 백업(omatree-settings*.json)이 없습니다.',
    settingsPick:list=>`복원할 백업 번호를 입력하세요:\n${list}`,
    settingsRestored:'설정을 복원했어요. 전부 적용하려면 OMA-Tree를 다시 시작하세요.',
    settingsInvalid:'올바른 OMA-Tree 설정 백업이 아니에요 — 아무것도 바꾸지 않았어요.',
    settingsSkipped:list=>`깨진 설정은 건너뛰었어요: ${list}`,
    settingsCorrupt:list=>`저장된 설정이 깨져 기본값을 쓰고 있어요 (원본은 그대로 둠): ${list}`,
    dupKeepOne:list=>`중복 묶음마다 최소 1개는 남겨야 해요. 남긴 파일:\n${list}`,
    protectedExcluded:n=>`🛡 보호된 시스템·인증 정보 항목 ${n}개 제외`,
    morePaths:n=>`… 외 ${n}개 경로`, 
    reportTitle:'OMA-Tree 보고서',generated:'만든 시각',folder:'폴더',rows:'행 수',
    pdfDone:(p,m)=>`PDF를 내보냈어요: ${p} (${m})`,
    scanningFiles:'파일 스캔 중…',sampleHash:'샘플 해시',fullHash:'전체 해시',
    largestDone:(n,scanned,total)=>`큰 파일 ${n}개 · ${scanned}개 파일 스캔 · 합계 ${total}`,
    dupDone:(g,wasted,scanned,cand)=>`중복 ${g}묶음 · 낭비 ${wasted} · ${scanned}개 파일 스캔 · 후보 ${cand}개`,
    dupGroup:(n,size,wasted)=>`${n}개 복사본 · 개당 ${size} · 낭비 ${wasted}`,
    truncatedNote:'(잘림 — 폴더를 좁히거나 최소 크기를 올리세요)',
    exported:path=>`내보냈어요: ${path}`,noResults:'결과 없음 — 큰 파일 또는 중복 파일을 실행하세요.',
    analysisCancelled:'분석을 취소했어요',
    types:'종류별',oldest:'오래된 파일',cleanup:'정리',snapshots:'스냅샷',
    mTypes:'파일 종류별 통계…',mOldest:'오래된 파일…',mCleanup:'정리 작업…',mSnapshot:'스캔 저장·비교…',
    olderThan:'기준',saveScan:'스캔 저장',compareNow:'지금과 비교',
    catNames:{image:'이미지',video:'동영상',audio:'오디오',document:'문서',archive:'압축',code:'코드',program:'프로그램',other:'기타'},
    typesDone:(n,scanned,total)=>`파일 종류 ${n}개 · ${scanned}개 파일 스캔 · 합계 ${total}`,
    oldestDone:(n,scanned,total)=>`오래된 파일 ${n}개 · ${scanned}개 파일 스캔 · 합계 ${total}`,
    ageBuckets:{'30d':'30일 이내','180d':'30–180일','1y':'180일–1년','3y':'1–3년',old:'3년 이상',unknown:'날짜 없음'},
    ageDays:d=>`${d}일 지남`,
    cleanupKinds:{cache:'캐시',temp:'임시 파일',backup:'백업 파일',empty_file:'빈 파일',empty_dir:'빈 폴더',broken_link:'깨진 링크'},
    cleanupDone:(n,size,scanned)=>`정리 후보 ${n}개 · 되찾을 수 있는 용량 ${size} · ${scanned}개 파일 스캔`,
    selectAll:'전부 선택',
    snapNone:'저장된 스캔이 없어요 — 스캔 저장을 누르면 이 폴더를 저장하고, 비교하면 그 뒤 늘어난/줄어든 폴더를 보여줘요.',
    snapSaved:(name,total)=>`스캔 저장했어요: ${name} · ${total}`,
    snapCompareDone:(changed,oldTotal,newTotal,when)=>`${when} 이후 바뀐 폴더 ${changed}개 · ${oldTotal} → ${newTotal}`,
    snapKinds:{grown:'늘어남',shrunk:'줄어듦',new:'새 폴더',deleted:'삭제됨'},
    snapDeleted:'스냅샷을 삭제했어요',
    unreadable:n=>`⚠ 읽을 수 없는 폴더 ${n}개`,skippedMounts:n=>`⏭ 건너뛴 마운트 ${n}개 (가상FS·다른 디스크·NFS·tmpfs·snap — 직접 들어가면 계산해요)`,
    hardlinkDup:n=>`하드링크 중복 ${n}개는 한 번만 계산`,symlinks:n=>`심볼릭 링크 ${n}개는 따라가지 않음`,
    skipReasons:{virtual_fs:'가상FS',nfs:'NFS',tmpfs:'tmpfs',snap:'snap',other_mount:'다른 마운트',other_filesystem:'다른 파일시스템',duplicate_root:'다른 행과 같은 폴더',cycle:'순환',unreadable:'읽을 수 없음'},
    menuFile:'파일',menuEdit:'편집',menuTools:'도구',menuHelp:'도움말',mBookmark:'현재 폴더 북마크',
    mOpen:'선택 항목 열기',mHiddenFiles:'숨김 파일',mViewList:'목록 보기',mViewTree:'TreeMap 보기',
    mRescanDisks:'디스크·폴더 재스캔',mHelp:'사용법',mAbout:'OMA-Tree 정보',
    helpText:'OMA-Tree — 빠른 탐색기 + 폴더 용량 TreeMap.\n\n• 왼쪽: 디스크(남은/사용/전체 용량), 장소, 북마크, 폴더 트리.\n• 목록 위 줄: ← → ↑ 홈, 경로 입력 + 이동, 현재 디스크 남은 용량.\n• 폴더 용량은 뒤에서 계산되고, 재스캔(F5)은 캐시를 비우고 디스크를 다시 읽어요.\n• 이동: 드래그앤드롭, 또는 잘라내기(Ctrl+X) + 붙여넣기(Ctrl+V). 이름변경 F2, 삭제=휴지통, Shift+삭제=영구 삭제.\n• TreeMap 보기: 타일 넓이 = 용량, 큰 것부터 앞쪽.\n• 도구줄의 큰 파일·중복 파일·내보내기, 폴더 용량은 병렬 스캔 + 세션 간 캐시.\n• 오른쪽 위: 한국어 ON/OFF 토글과 🎨 테마.',
    aboutText:'OMA-Tree v0.23.0 (omatree-v23)\nBuffloBox에서 떼낸 빠른 탐색기 + 폴더 용량 TreeMap.'}
};
const savedLang = storageGet('bufflotree-lang') || storageGet('bufflodisk-lang');
if (savedLang && savedLang !== 'en' && savedLang !== 'ko') settingsWarnings.push('bufflotree-lang');
let lang = savedLang === 'ko' ? 'ko' : 'en';
const t = () => T[lang];
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/"/g,'&quot;');
function fmt(n){if(n==null)return '—';const u=['B','KB','MB','GB','TB'];let i=0;while(n>=1024&&i<4){n/=1024;i++}return n.toFixed(i?1:0)+' '+u[i]}
function fmtDate(s){if(!s)return '';const d=new Date(s*1000);return d.toLocaleDateString()+' '+d.toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'})}
/* v18: unreadable folders + skipped mounts, shown with every result. */
function reportText(report){
  if (!report) return '';
  const lines = [];
  const show = list => (list||[]).slice(0,5)
    .map(x=>`  ${x.path} (${t().skipReasons[x.reason]||x.reason}${x.fstype?' · '+x.fstype:''})`).join('\n');
  if (report.unreadable_count) lines.push(t().unreadable(report.unreadable_count.toLocaleString()) +
    (report.unreadable?.length ? '\n' + show(report.unreadable) : ''));
  if (report.skipped_count) lines.push(t().skippedMounts(report.skipped_count.toLocaleString()) +
    (report.skipped_mounts?.length ? '\n' + show(report.skipped_mounts) : ''));
  if (report.hardlink_duplicates) lines.push(t().hardlinkDup(report.hardlink_duplicates.toLocaleString()));
  if (report.symlink_count) lines.push(t().symlinks(report.symlink_count.toLocaleString()));
  return lines.length ? '\n' + lines.join('\n') : '';
}

let cur = '', entries = [], selected = new Set(), lastClicked = null;
let history = [], histIdx = -1;
let clipboard = [];               // cut paths
const savedBookmarks = storageGet('bufflotree-bookmarks') ?? storageGet('bufflodisk-bookmarks');
let bookmarks = parseBookmarksValue(savedBookmarks);
if (bookmarks === null){ settingsWarnings.push('bufflotree-bookmarks'); bookmarks = []; }
const sizeCache = new Map();      // path -> {size, files}, LRU-capped (v15)
const SIZE_CACHE_MAX = 2000;      // unbounded cache grew forever while browsing
let sizeVersion = 0;
const placeholderPaths = new Set();  // disk-cache values not yet re-scanned this session              // bumped when a folder size lands / cache clears
function cacheSet(path, val){
  if (sizeCache.has(path)) sizeCache.delete(path);
  sizeCache.set(path, val);
  while (sizeCache.size > SIZE_CACHE_MAX) sizeCache.delete(sizeCache.keys().next().value);
  sizeVersion++;
}
function cacheClear(){ if (sizeCache.size) sizeCache.clear(); placeholderPaths.clear(); sizeVersion++; }
let navGen = 0;                   // stale size results are ignored
let sortKey = 'size', sortAsc = false;   // default: largest folder first
let viewMode = storageGet('bufflotree-view') === 'treemap' ? 'treemap' : 'list';
const THEMES = ['dark-green','navy','dark-gray','caramel','light-gray','slate'];
const DARK_THEMES = new Set(['dark-green','navy','dark-gray']);
// v8 theme rename migration: dark-red -> dark-gray, sage -> light-gray
const savedThemeRaw = storageGet('bufflotree-theme');
const savedTheme = {'dark-red':'dark-gray',sage:'light-gray'}[savedThemeRaw] || savedThemeRaw;
if (savedThemeRaw && !THEMES.includes(savedTheme)) settingsWarnings.push('bufflotree-theme');
let theme = THEMES.includes(savedTheme) ? savedTheme : 'caramel';
function applyTheme(name, persist = true){
  theme = THEMES.includes(name) ? name : 'caramel';
  document.documentElement.dataset.theme = theme;
  if (persist) storageSet('bufflotree-theme', theme);
  const sel = $('theme'); if (sel) sel.value = theme;
}
// Do not overwrite a broken saved theme with the default at
// startup; persist only a valid/migrated value or a user choice.
applyTheme(theme, THEMES.includes(savedTheme));
let diskList = [];
let homePath = '';

function applyLang(){
  document.documentElement.lang = lang;
  $('homeBtn').textContent=t().home; $('goBtn').textContent=t().go;
  $('calcLbl').textContent=t().calc; $('hiddenLbl').textContent=t().hidden;
  $('newFolderLbl').textContent=t().newFolder; $('bookmarkLbl').textContent=t().bookmark;
  $('cutLbl').textContent=t().cut; $('pasteLbl').textContent=t().paste;
  $('renameLbl').textContent=t().rename; $('deleteLbl').textContent=t().del;
  $('openLbl').textContent=t().open; if(!$('rescanBtn').disabled) $('rescanLbl').textContent=t().rescan; $('placesTitle').textContent=t().places;
  $('bookmarksTitle').textContent=t().bookmarks; $('treeTitle').textContent=t().folders;
  $('thName').textContent=t().name; $('thSize').textContent=t().size;
  $('thFiles').textContent=t().files; $('thModified').textContent=t().modified;
  $('disksTitle').textContent=t().disks; renderDisks();
  $('viewListLbl').textContent=t().listView; $('viewTreeLbl').textContent=t().treemapView;
  $('largestLbl').textContent=t().largest; $('dupLbl').textContent=t().duplicates;
  $('typesLbl').textContent=t().types; $('oldestLbl').textContent=t().oldest;
  $('cleanupLbl').textContent=t().cleanup; $('snapshotLbl').textContent=t().snapshots;
  $('mTypes').textContent=t().mTypes; $('mOldest').textContent=t().mOldest;
  $('mCleanup').textContent=t().mCleanup; $('mSnapshot').textContent=t().mSnapshot;
  $('runTypesLbl').textContent=t().types; $('runOldestLbl').textContent=t().oldest;
  $('runCleanupLbl').textContent=t().cleanup; $('runSnapshotLbl').textContent=t().snapshots;
  $('ageLbl').textContent=t().olderThan; $('snapSaveLbl').textContent=t().saveScan;
  $('snapCompareLbl').textContent=t().compareNow; $('snapDeleteLbl').textContent=t().del;
  $('typesBtn').dataset.tip=t().mTypes; $('oldestBtn').dataset.tip=t().mOldest;
  $('cleanupBtn').dataset.tip=t().mCleanup; $('snapshotBtn').dataset.tip=t().mSnapshot;
  $('exportLbl').textContent=t().exportLbl; $('filter').placeholder=t().filterPh;
  $('mLargest').textContent=t().mLargest; $('mDuplicates').textContent=t().mDuplicates;
  $('mExport').textContent=t().mExport;
  $('mReportHtml').textContent=t().mReportHtml; $('mReportPdf').textContent=t().mReportPdf;
  $('mSmart').textContent=t().mSmart; $('mCheckUpdate').textContent=t().mCheckUpdate;
  $('mUpdateSettings').textContent=t().mUpdateSettings; $('mExportLog').textContent=t().mExportLog;
  $('mSettingsBackup').textContent=t().mSettingsBackup; $('mSettingsRestore').textContent=t().mSettingsRestore;
  $('analysisTitle').textContent=t().analysis; $('minSizeLbl').textContent=t().minSize;
  $('limitLbl').textContent=t().showN; $('runLargestLbl').textContent=t().largest;
  $('runDupLbl').textContent=t().duplicates; $('cancelAnalysisLbl').textContent=t().cancel;
  $('selectExtrasLbl').textContent=t().selectExtras; $('trashSelectedLbl').textContent=t().trashSelected;
  $('exportFmtLbl').textContent=t().exportLbl; $('closeAnalysisLbl').textContent=t().close;
  $('athSize').textContent=t().size; $('athInfo').textContent=t().info; $('athPath').textContent=t().copyPath.replace(/ 복사|Copy /g,'') || 'Path';
  $('largestBtn').dataset.tip=t().mLargest; $('dupBtn').dataset.tip=t().mDuplicates;
  $('exportBtn').dataset.tip=t().mExport;
  const koOn = lang==='ko';
  $('langToggle').classList.toggle('on', koOn);
  $('langToggle').setAttribute('aria-checked', koOn);
  $('langState').textContent = koOn ? 'ON' : 'OFF';
  $('langToggle').dataset.tip = koOn ? '한국어 끄기 (English)' : '한국어 켜기';
  $('menuFile').textContent=t().menuFile; $('menuEdit').textContent=t().menuEdit;
  $('menuTools').textContent=t().menuTools; $('menuHelp').textContent=t().menuHelp;
  $('mNewFolder').textContent=t().newFolder; $('mBookmark').textContent=t().mBookmark;
  $('mOpen').textContent=t().mOpen; $('mOpenExternal').textContent=t().openExternal;
  $('mRescan').textContent=t().rescan; $('mRescan2').textContent=t().mRescanDisks;
  $('mCut').textContent=t().cut; $('mPaste').textContent=t().paste;
  $('mRename').textContent=t().rename; $('mCopyPath').textContent=t().copyPath;
  $('mDelete').textContent=t().del; $('mDeletePermanent').textContent=t().deletePermanent;
  $('mCalc').textContent=t().calc; $('mHidden').textContent=t().mHiddenFiles;
  $('mViewList').textContent=t().mViewList; $('mViewTree').textContent=t().mViewTree;
  $('mHelp').textContent=t().mHelp; $('mAbout').textContent=t().mAbout;
  syncMenuChecks();
  $('themeDark').label=t().themeDark; $('themeCalm').label=t().themeCalm;
  document.querySelectorAll('#theme option').forEach(o=>{ o.textContent=t().themeNames[o.value]||o.value; });
  $('theme').value=theme; renderBookmarks(); updateClipInfo(); updateSortHeaders(); updateViewButtons();
  // v11: fast hover tooltips (data-tip) kept at BuffloZip v25 size, wording follows the language
  const tips={backBtn:lang==='ko'?'뒤로 (Alt+←)':'Back (Alt+←)',fwdBtn:lang==='ko'?'앞으로 (Alt+→)':'Forward (Alt+→)',
    upBtn:lang==='ko'?'상위 폴더':'Up one folder',rescanBtn:t().rescan+' (F5)',newFolderBtn:t().newFolder,
    bookmarkBtn:t().bookmark,cutBtn:t().cut+' (Ctrl+X)',pasteBtn:t().paste+' (Ctrl+V)',renameBtn:t().rename+' (F2)',
    deleteBtn:t().del+' (Del)',openBtn:t().open,viewListBtn:t().listView,
    homeBtn:lang==='ko'?'홈 폴더로':'Go to home folder',goBtn:lang==='ko'?'입력한 경로로 이동':'Go to the typed path',
    viewTreeBtn:lang==='ko'?'TreeMap 보기 — 타일 넓이 = 용량':'TreeMap view — tile area = size'};
  for (const [id,tip] of Object.entries(tips)) $(id).dataset.tip=tip;
  $('disksRefresh').title=lang==='ko'?'디스크 새로고침':'Refresh disks';
  document.querySelector('.themePick').title=lang==='ko'?'테마':'Theme';
}

/* ---------- disks: total / used / free + % (statvfs, no scan) ---------- */
function diskBarClass(usedPct){ return usedPct>=90?'crit':usedPct>=75?'warn':'ok'; }
function curDiskOf(path){
  let best=null;
  for (const d of diskList){
    const m=d.mount.replace(/\/$/,'');
    if ((path===d.mount || path.startsWith(m+'/')) && (!best || d.mount.length>best.mount.length)) best=d;
  }
  return best;
}
async function loadDisks(){
  try{ diskList = await invoke('disks'); }catch(err){ diskList=[]; logError('disks: '+err); }
  renderDisks(); fillSmartBadges();
  if (entries.length) scheduleRender();   // v20: % base + gap rows need disk data
}
function renderDisks(){
  const box=$('disks'); if(!box) return;
  const curD=curDiskOf(cur);
  box.innerHTML=diskList.map(d=>{
    const usedPct=d.total?d.used*100/d.total:0, freePct=d.total?d.free*100/d.total:0;
    return `<div class="diskItem ${curD&&d.mount===curD.mount?'active':''}" data-p="${esc(d.mount)}"
      title="${esc(d.device)} · ${esc(d.fstype)}">
      <div class="diskHead"><span>💽 ${esc(d.mount)}</span><b>${freePct.toFixed(1)}% ${t().free}</b></div>
      <div class="diskBar"><div class="diskFill ${diskBarClass(usedPct)}" style="width:${usedPct.toFixed(1)}%"></div></div>
      <div class="diskNums">${t().free} <b>${fmt(d.free)}</b> · ${t().used} ${fmt(d.used)} (${usedPct.toFixed(1)}%) · ${t().totalLbl} ${fmt(d.total)}</div>
    </div>`;
  }).join('');
  box.querySelectorAll('.diskItem').forEach(el=>{
    el.onclick=()=>navigate(el.dataset.p);
    el.oncontextmenu=ev=>showSideCtx(ev, el, el.dataset.p, 'disk');
    makeDropTarget(el, el.dataset.p);
  });
  const cd=$('curDisk');
  if (curD){
    const usedPct=curD.total?curD.used*100/curD.total:0, freePct=curD.total?curD.free*100/curD.total:0;
    cd.innerHTML=`<span>💽 <b>${esc(curD.mount)}</b></span>
      <span class="diskBar wide"><span class="diskFill ${diskBarClass(usedPct)}" style="width:${usedPct.toFixed(1)}%"></span></span>
      <span>${t().free} <b>${fmt(curD.free)} (${freePct.toFixed(1)}%)</b> ${t().ofTotal} ${t().totalLbl} ${fmt(curD.total)} · ${t().used} ${fmt(curD.used)} (${usedPct.toFixed(1)}%)</span>`;
    cd.style.display='inline-flex';
  } else cd.style.display='none';
}

/* ---------- navigation: list only, never a full scan ---------- */
async function navigate(path, push=true, calc=true){
  const gen = ++navGen;
  // v15: tell Rust to abort folder-size scans from earlier folders instead
  // of letting them pile up in the blocking pool on every navigation.
  invoke('cancel_scans', {epoch: gen}).catch(()=>{});
  try{
    const r = await invoke('list_dir', {path});
    if (gen !== navGen) return;
    cur = r.path; $('path').value = r.path;
    entries = r.entries;
    selected.clear(); lastClicked = null;
    if (push){
      history = history.slice(0, histIdx+1); history.push(cur); histIdx = history.length-1;
    }
    $('backBtn').disabled = histIdx <= 0;
    $('fwdBtn').disabled = histIdx >= history.length-1;
    renderRows(true); markActiveSide(); expandTreeTo(cur); loadDisks();
    if (calc && $('calcSizes').checked) fillSizes(gen);
  }catch(err){ $('status').textContent = String(err); OMAProgress.error(String(err)); }
}
function entrySize(e){ return e.is_dir ? (sizeCache.get(e.path)?.size ?? null) : (e.size ?? 0); }
let listCache = null;   // {key, list, known, pending} — avoids re-sort/re-scan per render
function visibleEntries(){
  const showHidden = $('showHidden').checked;
  const filter = ($('filter')?.value || '').trim().toLowerCase();
  const key = [cur, entries.length, showHidden, sortKey, sortAsc, sizeVersion, filter].join('|');
  if (listCache && listCache.key === key) return listCache.list;
  let list = entries.filter(e => (showHidden || !e.name.startsWith('.')) &&
    (!filter || e.name.toLowerCase().includes(filter)));
  const filesOf = e => e.is_dir ? (sizeCache.get(e.path)?.files ?? -1) : 1;
  list.sort((a,b)=>{
    let v = 0;
    if (sortKey==='name'){
      v = (b.is_dir-a.is_dir) || a.name.toLowerCase().localeCompare(b.name.toLowerCase());
      return sortAsc ? v : -v;
    }
    if (sortKey==='size'){
      const sa = entrySize(a), sb = entrySize(b);
      // Not-yet-calculated folders always sink to the bottom, either way.
      if (sa==null && sb==null) return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
      if (sa==null) return 1;
      if (sb==null) return -1;
      v = sa - sb;
    }
    else if (sortKey==='files') v = filesOf(a)-filesOf(b);
    else if (sortKey==='modified') v = (a.modified||0)-(b.modified||0);
    if (v===0) v = a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    return sortAsc ? v : -v;
  });
  let known = 0, pending = false;
  for (const e of list){ const sz = entrySize(e); if (sz) known += sz; if (e.is_dir && !sizeCache.has(e.path)) pending = true; }
  listCache = {key, list, known, pending};
  return list;
}
function updateSortHeaders(){
  const labels = {thName:t().name, thSize:t().size, thPct:'%', thFiles:t().files, thModified:t().modified};
  const thPctEl = $('thPct'); if (thPctEl) thPctEl.title = t().pctOfUsed;
  for (const [id,label] of Object.entries(labels)){
    const th = $(id); if (!th) continue;
    const active = th.dataset.sort === sortKey && id !== 'thPct';
    th.classList.toggle('sorted', active);
    th.innerHTML = esc(label) + (active ? ` <span class="sortArrow">${sortAsc?'▲':'▼'}</span>` : '');
    th.setAttribute('aria-sort', active ? (sortAsc?'ascending':'descending') : 'none');
  }
}
function updateViewButtons(){
  $('viewListBtn').classList.toggle('active', viewMode==='list');
  $('viewTreeBtn').classList.toggle('active', viewMode==='treemap');
  $('viewListBtn').setAttribute('aria-pressed', viewMode==='list');
  $('viewTreeBtn').setAttribute('aria-pressed', viewMode==='treemap');
  $('tableWrap').hidden = viewMode !== 'list';
  $('treemapWrap').hidden = viewMode !== 'treemap';
  $('analysisWrap').hidden = viewMode !== 'analysis';
}
function setViewMode(mode){
  if (viewMode==='analysis' && mode!=='analysis') cancelAnalysis();
  viewMode = mode;
  storageSet('bufflotree-view', mode);
  updateViewButtons();
  if (mode==='treemap' && !$('calcSizes').checked){
    // TreeMap needs sizes: turn calculation on instead of showing equal tiles.
    $('calcSizes').checked = true;
    fillSizes(navGen);
  }
  renderRows();
}
/* v20: at a mount root the visible list cannot add up to disk used:
   skipped mounts below the root (bind/subvolume/snap), unreadable
   folders, reserved blocks, deleted-but-open files and FS metadata
   are used space the scan never counted. Show the gap as explicit
   rows so known + difference = used, and base every % on used. */
function reconciliation(known, pending){
  if (pending || !$('calcSizes').checked || known<=0) return null;
  if (($('filter')?.value||'').trim()) return null;   // filtered subset
  const d = curDiskOf(cur);
  if (!d || d.mount !== cur || !d.used) return null;
  const diff = d.used - known;
  const reserved = diff > 0 ? Math.min(d.reserved||0, diff) : 0;
  return {disk:d, used:d.used, diff, reserved, other:diff-reserved};
}
function diffRowsHtml(rec, base){
  if (!rec) return '';
  const row = (label, size) => {
    const pct = base ? size*100/base : 0;
    return `<tr class="diffRow"><td title="${esc(label)}">🧮 ${esc(label)}</td>`+
      `<td>${size<0?'-':''}${fmt(Math.abs(size))}</td>`+
      `<td><div class="bar diffBar" style="width:${Math.max(Math.abs(pct),0.5)}%"></div>${pct.toFixed(1)}%</td>`+
      `<td>—</td><td></td></tr>`;
  };
  let html = '';
  if (rec.reserved > 0) html += row(t().reservedRow, rec.reserved);
  if (rec.other > 0) html += row(t().diffRow, rec.other);
  else if (rec.other < 0) html += row(t().overlapRow, rec.other);
  return html;
}
function statusLine(list, known, pending){
  const rec = reconciliation(known, pending);
  $('status').textContent = `${cur} · ${list.length} ${t().items} · ` +
    (rec ? t().reconciled(fmt(known), fmt(rec.diff), fmt(rec.used)) + ` / ${t().totalLbl} ${fmt(rec.disk.total)}`
         : `${t().total} ${fmt(known)}`) +
    (pending && $('calcSizes').checked ? ` · ${t().calculating}` : '') +
    (viewMode==='treemap' ? ` · ${t().treemapHint}` : '');
}
function bindEntryEl(el, p, isDir){
  el.onclick = ev => selectRow(p, ev);
  el.ondblclick = () => isDir ? navigate(p) : openPath(p);
  el.oncontextmenu = ev => { ev.preventDefault(); if(!selected.has(p)) selectRow(p,{}); showCtx(ev.clientX, ev.clientY, p, isDir); };
  el.ondragstart = ev => {
    const paths = selected.has(p) ? [...selected] : [p];
    ev.dataTransfer.setData('text/bufflotree-paths', JSON.stringify(paths));
    ev.dataTransfer.effectAllowed = 'move';
  };
  if (isDir) makeDropTarget(el, p);
}
/* TreeMap: tile area proportional to size, largest tile first (top-left).
   Sizes still calculating get a small placeholder tile that grows in place
   as fillSizes() re-renders. Beyond 300 tiles the rest is one "+N more"
   tile so huge folders stay responsive; List view shows everything. */
const TREEMAP_MAX_TILES = 300;
function tileColor(e, i){
  let hash = 0;
  for (const ch of e.name) hash = (hash*31 + ch.charCodeAt(0)) >>> 0;
  const hue = e.is_dir ? 28 + (hash % 46) : 82 + (hash % 70);   // folders warm, files green-grey
  const light = DARK_THEMES.has(theme) ? 26 + (hash % 16) : 62 + (hash % 18);
  return `hsl(${hue} 52% ${light}%)`;
}
function renderTreemap(list, known, pending){
  statusLine(list, known, pending);
  const box = $('treemap');
  if (!list.length){ box.innerHTML = `<div class="treemapEmpty">${t().emptyFolder}</div>`; return; }
  const W = box.clientWidth || 800, H = box.clientHeight || 500;
  const placeholder = Math.max(known * 0.0015, 1);
  // v15: one pass keeping only the largest TREEMAP_MAX_TILES (min-heap);
  // the old map+sort built an object per entry on every re-render, which
  // is what blew up memory in folders with 100k+ items.
  const heap = []; let restCount = 0, restSize = 0;
  const heapPush = it => { heap.push(it); let i = heap.length-1;
    while (i > 0){ const par = (i-1)>>1; if (heap[par].w <= heap[i].w) break;
      [heap[par],heap[i]] = [heap[i],heap[par]]; i = par; } };
  const heapPopMin = () => { const top = heap[0], last = heap.pop();
    if (heap.length){ heap[0] = last; let i = 0;
      for (;;){ let m = i; const l = 2*i+1, r = l+1;
        if (l < heap.length && heap[l].w < heap[m].w) m = l;
        if (r < heap.length && heap[r].w < heap[m].w) m = r;
        if (m === i) break; [heap[m],heap[i]] = [heap[i],heap[m]]; i = m; } }
    return top; };
  for (const e of list){
    const size = entrySize(e);
    const w = size!=null && size>0 ? size : placeholder;
    if (heap.length < TREEMAP_MAX_TILES) heapPush({e, size, w});
    else if (w > heap[0].w){ const out = heapPopMin(); restCount++; restSize += out.size||0; heapPush({e, size, w}); }
    else { restCount++; restSize += size||0; }
  }
  const shown = heap.sort((a,b)=> b.w - a.w || a.e.name.localeCompare(b.e.name));
  const layoutItems = shown.map((it,idx)=>({entry:it.e, size:it.size, idx, weight: it.w}));
  if (restCount){
    layoutItems.push({entry:null, restCount, size:restSize,
      weight: restSize>0 ? restSize : placeholder});
  }
  const tiles = window.OMATreemap.layout(layoutItems, 0, 0, W, H);
  box.innerHTML = tiles.map(tile=>{
    const it = tile.item;
    const style = `left:${tile.x}px;top:${tile.y}px;width:${Math.max(tile.w,0)}px;height:${Math.max(tile.h,0)}px`;
    if (!it.entry){
      return `<div class="tile more" style="${style}" title="${esc(t().moreItems(it.restCount))}">
        ${tile.w>70&&tile.h>30?`<div class="tileName">${esc(t().moreItems(it.restCount))}</div>`:''}
        ${tile.w>110&&tile.h>52?`<div class="tileMeta">${fmt(it.size)}</div>`:''}</div>`;
    }
    const e = it.entry, idx = it.idx;
    const pctBase = reconciliation(known, pending)?.used || known;
    const pct = pctBase && it.size!=null ? it.size*100/pctBase : 0;
    const font = Math.max(11, Math.min(22, Math.sqrt(tile.w*tile.h)/7));
    const tip = `${e.path}\n${it.size==null?'…':fmt(it.size)}${pctBase&&it.size!=null?` · ${pct.toFixed(1)}%`:''}` +
      (e.is_dir && sizeCache.get(e.path) ? ` · ${sizeCache.get(e.path).files} ${t().files}` : '');
    return `<div class="tile ${selected.has(e.path)?'selected':''} ${it.size==null?'pending':''}"
      draggable="true" data-p="${esc(e.path)}" data-d="${e.is_dir}" title="${esc(tip)}"
      style="${style};background:${tileColor(e, idx)}">
      ${tile.w>56&&tile.h>26?`<div class="tileName" style="font-size:${font}px">${e.is_dir?'📁':'📄'} ${esc(e.name)}</div>`:''}
      ${tile.w>96&&tile.h>50?`<div class="tileMeta">${it.size==null?'…':fmt(it.size)}${known&&it.size!=null?` · ${pct.toFixed(1)}%`:''}</div>`:''}
    </div>`;
  }).join('');
  box.querySelectorAll('.tile[data-p]').forEach(el=>bindEntryEl(el, el.dataset.p, el.dataset.d==='true'));
}
/* v15: virtualized list — only the rows in (and near) the viewport become
   DOM nodes. Rendering every row of a 100k-item folder was the main
   memory blow-up (one <tr> + 5 <td> + handlers per item). */
const ROW_H = 28, ROW_OVERSCAN = 12;
let renderQueued = false;
function scheduleRender(){
  if (renderQueued) return;
  renderQueued = true;
  setTimeout(()=>{ renderQueued = false; renderRows(); }, 150);
}
function renderRows(resetScroll){
  updateSortHeaders(); updateViewButtons();
  if (viewMode==='analysis'){ statusLine(visibleEntries(), listCache?.known||0, false); return; }
  const list = visibleEntries();
  const known = listCache.known, pending = listCache.pending;
  if (viewMode==='treemap'){ renderTreemap(list, known, pending); return; }
  statusLine(list, known, pending);
  const wrap = $('tableWrap');
  if (resetScroll) wrap.scrollTop = 0;
  const rec = reconciliation(known, pending);
  const pctBase = rec ? rec.used : known;
  if (!list.length){
    $('rows').innerHTML = `<tr class="emptyRow"><td colspan="5"><div class="emptyBox"><div class="emptyIc">📂</div>${t().emptyFolder}</div></td></tr>` + diffRowsHtml(rec, pctBase);
    return;
  }
  const viewH = wrap.clientHeight || 600;
  let start = Math.max(0, Math.floor(wrap.scrollTop / ROW_H) - ROW_OVERSCAN);
  const count = Math.ceil(viewH / ROW_H) + ROW_OVERSCAN * 2;
  if (start > list.length - 1) start = Math.max(0, list.length - count);
  const end = Math.min(list.length, start + count);
  let html = '';
  if (start > 0) html += `<tr class="spacer"><td colspan="5" style="height:${start*ROW_H}px"></td></tr>`;
  for (let i = start; i < end; i++){
    const e = list[i];
    const c = sizeCache.get(e.path);
    const size = e.is_dir ? c?.size : e.size;
    const pct = pctBase && size!=null ? size*100/pctBase : 0;
    html += `<tr class="${e.is_dir?'dir':''} ${selected.has(e.path)?'selected':''}" draggable="true"
      data-p="${esc(e.path)}" data-d="${e.is_dir}">
      <td title="${esc(e.name)}">${e.is_dir?'📁':'📄'} ${esc(e.name)}${e.is_symlink?' 🔗':''}${c?.report&&(c.report.unreadable_count||c.report.skipped_count)?' ⚠':''}</td>
      <td class="${e.is_dir&&!c?'pending':''}" title="${esc(reportText(c?.report).trim())}">${e.is_dir&&!c?'…':fmt(size)}</td>
      <td>${size!=null?`<div class="bar" style="width:${Math.max(pct,0.5)}%"></div>${pct.toFixed(1)}%`:''}</td>
      <td>${e.is_dir ? (c?c.files:'…') : 1}</td>
      <td>${fmtDate(e.modified)}</td></tr>`;
  }
  if (end < list.length) html += `<tr class="spacer"><td colspan="5" style="height:${(list.length-end)*ROW_H}px"></td></tr>`;
  html += diffRowsHtml(rec, pctBase);   // v20: gap rows, always at the end
  $('rows').innerHTML = html;
  document.querySelectorAll('#rows tr[data-p]').forEach(tr=>bindEntryEl(tr, tr.dataset.p, tr.dataset.d==='true'));
}
function selectRow(p, ev){
  if (ev.shiftKey && lastClicked){
    const list = visibleEntries();
    const a = list.findIndex(e=>e.path===lastClicked), b = list.findIndex(e=>e.path===p);
    selected = new Set(list.slice(Math.min(a,b), Math.max(a,b)+1).map(e=>e.path));
  } else if (ev.ctrlKey || ev.metaKey){
    selected.has(p) ? selected.delete(p) : selected.add(p); lastClicked = p;
  } else { selected = new Set([p]); lastClicked = p; }
  renderRows();
}

/* Folder sizes v16: ONE parallel batch scan in Rust (all visible
   folders + splitting huge folders across workers). Cached sizes from
   previous sessions show instantly, then fresh results replace them
   folder by folder via "dir-size" events. Navigating away bumps
   navGen/epoch so stale work is cancelled in Rust and ignored here. */
let sizeEventHandler = null;
let analysisProgressHandler = null;
if (window.__TAURI__.event){
  window.__TAURI__.event.listen('dir-size', ev=>{
    if (sizeEventHandler) sizeEventHandler(ev.payload);
  });
  window.__TAURI__.event.listen('analysis-progress', ev=>{
    if (analysisProgressHandler) analysisProgressHandler(ev.payload);
  });
}
async function fillSizes(gen, title){
  const queue = visibleEntries().filter(e=>e.is_dir)
    .map(e=>e.path)
    .filter(p=>!sizeCache.has(p) || placeholderPaths.has(p) || !!title);
  const fresh = queue.filter(p=>!sizeCache.has(p));
  if (!queue.length) return;
  // Instant placeholders from the disk cache, then a fresh scan of
  // everything visible (cached numbers are replaced as folders finish).
  if (fresh.length){
    try{
      const cached = await invoke('cached_sizes', {paths: fresh});
      if (gen === navGen && cached.length){
        for (const r of cached){ cacheSet(r.path, {size:r.size, files:r.files, report:r.report}); placeholderPaths.add(r.path); }
        scheduleRender();
      }
    }catch(err){ logError('cached_sizes: '+err); }
  }
  if (gen !== navGen) return;
  const prog = OMAProgress.start(title || t().calculating,
    { total: queue.length, current: cur, background: !title });
  let doneCount = 0;
  sizeEventHandler = payload => {
    if (!payload || payload.epoch !== gen) return;
    cacheSet(payload.path, {size:payload.size, files:payload.files, report:payload.report});
    placeholderPaths.delete(payload.path);
    doneCount++;
    prog.update(doneCount, queue.length, payload.path);
    if (gen === navGen) scheduleRender();
  };
  try{
    const results = await invoke('dir_sizes', {paths: queue, epoch: gen});
    if (gen === navGen){
      for (const r of results){ cacheSet(r.path, {size:r.size, files:r.files, report:r.report}); placeholderPaths.delete(r.path); }
      renderRows();
      prog.done(`${queue.length} ${t().items} · ${cur}`);
    } else prog.hide();
  }catch(err){
    if (gen === navGen && String(err) !== 'cancelled') prog.error(String(err));
    else prog.hide();
  } finally {
    if (sizeEventHandler) sizeEventHandler = null;
  }
}

/* ---------- left: places, bookmarks, lazy tree ---------- */
async function renderPlaces(){
  const places = await invoke('places');
  $('places').innerHTML = places.map(p=>
    `<div class="sideItem" data-p="${esc(p.path)}">📁 ${esc(p.name)}</div>`).join('');
  document.querySelectorAll('#places .sideItem').forEach(el=>{
    el.onclick = ()=>navigate(el.dataset.p);
    el.oncontextmenu = ev=>showSideCtx(ev, el, el.dataset.p, 'place');
    makeDropTarget(el, el.dataset.p);
  });
}
function renderBookmarks(){
  $('bookmarks').innerHTML = bookmarks.length ? bookmarks.map(p=>
    `<div class="sideItem" data-p="${esc(p)}" title="${esc(p)}">★ ${esc(p.split('/').filter(Boolean).pop()||p)}<span class="del" data-del="${esc(p)}">✕</span></div>`).join('')
    : `<div class="sideItem" style="color:var(--pending)">${t().noBookmarks}</div>`;
  document.querySelectorAll('#bookmarks .sideItem[data-p]').forEach(el=>{
    el.onclick = ev => { if(ev.target.dataset.del) return; navigate(el.dataset.p); };
    el.oncontextmenu = ev=>showSideCtx(ev, el, el.dataset.p, 'bookmark');
    el.draggable = true;
    el.ondragstart = ev=>{
      ev.dataTransfer.setData('text/bufflotree-paths', JSON.stringify([el.dataset.p]));
      ev.dataTransfer.effectAllowed='move';
    };
    makeDropTarget(el, el.dataset.p);
  });
  document.querySelectorAll('#bookmarks .del').forEach(el=> el.onclick = ()=>{
    bookmarks = bookmarks.filter(b=>b!==el.dataset.del);
    storageSet('bufflotree-bookmarks', JSON.stringify(bookmarks)); renderBookmarks();
  });
}
function treeNode(path, label){
  const node = document.createElement('div'); node.className='treeNode'; node.dataset.p=path;
  node.innerHTML = `<div class="treeRow" data-p="${esc(path)}"><span class="tw">▶</span>📁 ${esc(label)}</div><div class="treeKids" style="display:none"></div>`;
  const row = node.querySelector('.treeRow'), kids = node.querySelector('.treeKids'), tw = node.querySelector('.tw');
  let loaded = false;
  tw.onclick = async ev => {
    ev.stopPropagation();
    if (kids.style.display === 'none'){
      kids.style.display='block'; tw.textContent='▼';
      if (!loaded){
        loaded = true;
        try{
          const dirs = await invoke('list_subdirs',{path});
          const showHidden = $('showHidden').checked;
          const vis = dirs.filter(d=>showHidden||!d.name.startsWith('.'));
          // v15: cap tree DOM nodes; a folder with 100k subfolders must
          // not become 100k tree nodes. Open it in the list to see all.
          vis.slice(0, 1000).forEach(d=>kids.appendChild(treeNode(d.path, d.name)));
          if (vis.length > 1000){
            const more = document.createElement('div');
            more.className = 'treeRow'; more.style.color = 'var(--pending)';
            more.textContent = t().moreItems(vis.length - 1000);
            more.onclick = ()=>navigate(path);
            kids.appendChild(more);
          }
        }catch(err){ $('status').textContent = `${path}: ${err}`; logError('list_subdirs: '+err); }
      }
    } else { kids.style.display='none'; tw.textContent='▶'; }
  };
  row.onclick = ()=>navigate(path);
  row.ondblclick = ()=>tw.click();
  row.oncontextmenu = ev=>showSideCtx(ev, row, path, 'tree', {
    expanded: ()=>kids.style.display!=='none',
    toggle: ()=>tw.click(),
  });
  row.draggable = true;
  row.ondragstart = ev=>{
    ev.dataTransfer.setData('text/bufflotree-paths', JSON.stringify([path]));
    ev.dataTransfer.effectAllowed='move';
  };
  makeDropTarget(row, path);
  node._expand = async ()=>{ if(kids.style.display==='none') await tw.onclick({stopPropagation(){}}); };
  node._kids = kids;
  return node;
}
async function renderTree(){
  const home = await invoke('home_path');
  homePath = home;
  $('tree').innerHTML='';
  $('tree').appendChild(treeNode(home, home.split('/').filter(Boolean).pop()||home));
  $('tree').appendChild(treeNode('/', '/'));
  markActiveSide();
}
/* Expand tree along current path if nodes exist; never scans beyond that. */
async function expandTreeTo(path){
  markActiveSide();
  let node = [...document.querySelectorAll('#tree > .treeNode')]
    .find(n => path === n.dataset.p || path.startsWith(n.dataset.p.replace(/\/$/,'')+'/'));
  while (node && node.dataset.p !== path){
    await node._expand();
    const next = [...node._kids.children].find(n => path === n.dataset.p || path.startsWith(n.dataset.p+'/'));
    if (!next) break;
    node = next;
  }
  markActiveSide();
}
function markActiveSide(){
  document.querySelectorAll('.sideItem[data-p], .treeRow[data-p], .diskItem[data-p]').forEach(el=>
    el.classList.toggle('active', el.dataset.p === cur));
}

/* ---------- path helpers for left-side operations ---------- */
const normPath = p => p.length>1 ? p.replace(/\/+$/,'') : p;
const parentOf = p => normPath(p).replace(/\/[^/]+$/,'') || '/';
const baseOf = p => normPath(p).split('/').filter(Boolean).pop() || p;
const isSameOrInside = (p, root) => {
  const a=normPath(p), b=normPath(root);
  return a===b || a.startsWith(b==='/' ? '/' : b+'/');
};
/* v23 protected paths, mirrored from core_ops (the backend
   enforces the same list): system trees and credential stores
   cannot be renamed/moved/deleted or offered as cleanup
   candidates. Exact-only entries keep their contents manageable. */
const PROTECTED_SUBTREES = ['/bin','/boot','/dev','/etc','/lib','/lib64','/proc','/root','/run','/sbin','/sys','/usr','/var'];
const PROTECTED_HOME_SUBTREES = ['.ssh','.gnupg','.aws','.azure','.kube','.docker','.password-store','.pki','.config/gcloud','.local/share/keyrings'];
const isProtectedPath = p => {
  const n = normPath(p);
  if (['/','/home','/mnt','/media','/opt','/srv','/tmp','/dev/shm','/run/user'].includes(n)) return true;
  // User-data areas inside system trees: contents manageable.
  if (['/dev/shm/','/run/user/','/var/tmp/'].some(r => n.startsWith(r))) return false;
  if (PROTECTED_SUBTREES.some(r => n === r || n.startsWith(r + '/'))) return true;
  if (homePath){
    const h = normPath(homePath);
    if (n === h) return true;
    if ([h+'/.local/share/Trash', h+'/.local/share/oma-tree', h+'/.cache/oma-tree'].includes(n)) return true;
    if (PROTECTED_HOME_SUBTREES.some(rel => n === h+'/'+rel || n.startsWith(h+'/'+rel+'/'))) return true;
  }
  return false;
};
function saveBookmarks(){
  storageSet('bufflotree-bookmarks', JSON.stringify(bookmarks));
  renderBookmarks(); markActiveSide();
}
function remapPath(p, oldRoot, newRoot){
  if (!isSameOrInside(p, oldRoot)) return p;
  const suffix = normPath(p).slice(normPath(oldRoot).length);
  return normPath(newRoot) + suffix;
}
function remapBookmarks(oldRoot, newRoot){
  bookmarks = [...new Set(bookmarks.map(b=>remapPath(b, oldRoot, newRoot)))];
  saveBookmarks();
}
function dropBookmarksUnder(root){
  bookmarks = bookmarks.filter(b=>!isSameOrInside(b, root));
  saveBookmarks();
}

/* ---------- drag & drop move (internal + from other apps) ---------- */
function makeDropTarget(el, destDir){
  el.ondragover = ev => { ev.preventDefault(); el.classList.add('dropHover'); };
  el.ondragleave = ()=>el.classList.remove('dropHover');
  el.ondrop = async ev => {
    ev.preventDefault(); el.classList.remove('dropHover');
    let paths = [];
    try{ paths = JSON.parse(ev.dataTransfer.getData('text/bufflotree-paths') || ev.dataTransfer.getData('text/bufflodisk-paths') || '[]'); }catch{}
    if (!paths.length && ev.dataTransfer.files.length)
      paths = [...ev.dataTransfer.files].map(f=>f.path).filter(Boolean);
    if (paths.length) await moveMany(paths, destDir);
  };
}
async function moveMany(paths, destDir){
  const errors = [];
  let nextCur = cur;
  const prog = OMAProgress.start(`${t().moved} → ${destDir}`, { total: paths.length, current: destDir });
  let doneCount = 0;
  for (const p of paths){
    prog.update(doneCount, paths.length, p);
    if (normPath(p) === normPath(destDir)) continue;
    if (isProtectedPath(p)){ errors.push(`${p}: ${t().protectedNote}`); continue; }
    try{
      const dest = await invoke('move_path',{src:p, destDir});
      sizeCache.delete(p);
      remapBookmarks(p, dest);
      clipboard = clipboard.filter(c=>!isSameOrInside(c,p));
      if (isSameOrInside(nextCur,p)) nextCur = remapPath(nextCur,p,dest);
    }
    catch(err){ errors.push(`${p}: ${err}`); }
    doneCount++; prog.update(doneCount, paths.length, p);
  }
  updateClipInfo();
  await navigate(nextCur, false);
  await renderTree(); await expandTreeTo(cur); loadDisks();
  $('status').textContent = errors.length ? errors.join(' · ') : `${t().moved} → ${destDir}`;
  if (errors.length) prog.error(errors.join('\n'));
  else prog.done(`${paths.length} ${t().items} → ${destDir}`);
}
/* External drop anywhere on the right pane moves into current folder. */
if (window.__TAURI__.event){
  window.__TAURI__.event.listen('tauri://drag-drop', async ev=>{
    const paths = ev.payload?.paths || [];
    if (paths.length && cur) await moveMany(paths, cur);
  });
}

/* ---------- file operations ---------- */
function updateClipInfo(){ $('clipInfo').textContent = clipboard.length ? t().cutInfo(clipboard.length) : ''; }
async function refresh(){ cacheClear(); await navigate(cur, false); renderTree(); loadDisks(); }

/* Rescan: clear the folder-size cache, re-list the current folder,
   re-read disk free/used/total, rebuild the tree, then recalculate
   visible folder sizes from scratch and wait for them. */
let rescanning = false;
async function rescan(){
  if (rescanning || !cur) return;
  rescanning = true;
  const btn = $('rescanBtn');
  btn.disabled = true; $('rescanLbl').textContent = t().rescanning;
  $('status').textContent = t().rescanning;
  const prog = OMAProgress.start(t().rescanning, { current: cur });
  try{
    cacheClear();
    await navigate(cur, false, false);   // fresh listing, sizes not started yet
    await loadDisks();                    // fresh disk totals / free %
    await renderTree(); await expandTreeTo(cur);
    if ($('calcSizes').checked) await fillSizes(navGen, t().rescanning);
    renderRows();
    $('status').textContent += ` · ${t().rescanned}`;
    prog.done(t().rescanned);
  } catch(err){ prog.error(String(err)); $('status').textContent = String(err); }
  finally {
    rescanning = false;
    btn.disabled = false; $('rescanLbl').textContent = t().rescan;
  }
}
$('rescanBtn').onclick = rescan;

async function createFolderIn(parent, openAfter=false){
  const name = prompt(t().newFolderPrompt); if(!name) return;
  const prog = OMAProgress.start(t().newFolder, { total: 1, current: parent + '/' + name.trim() });
  try{
    await invoke('create_dir',{parent, name});
    if (openAfter) await navigate(parent);
    else await refresh();
    await renderTree(); await expandTreeTo(cur); loadDisks();
    $('status').textContent = `${t().created}: ${normPath(parent)==='/'?'':normPath(parent)}/${name.trim()}`;
    prog.done($('status').textContent);
  }
  catch(err){ $('status').textContent=String(err); prog.error(String(err)); }
}
function addBookmark(p){
  if (!bookmarks.includes(p)) bookmarks.push(p);
  saveBookmarks();
}
function removeBookmark(p){
  bookmarks = bookmarks.filter(b=>b!==p);
  saveBookmarks();
}
function cutPaths(paths){
  const usable = paths.filter(p=>!isProtectedPath(p));
  const skipped = paths.filter(p=>isProtectedPath(p));
  if (!usable.length){
    $('status').textContent = t().protectedNote + (skipped.length ? ': ' + skipped.join(', ') : '');
    return;
  }
  clipboard = usable; updateClipInfo();
  $('status').textContent = t().cutInfo(clipboard.length) +
    (skipped.length ? ` · ${t().protectedNote}: ${skipped.join(', ')}` : '');
}
async function pasteInto(destDir){
  if (!clipboard.length) return;
  const paths = clipboard; clipboard = []; updateClipInfo();
  await moveMany(paths, destDir);
}
async function renamePath(p){
  if (isProtectedPath(p)){ $('status').textContent=t().protectedNote; return; }
  const name = prompt(t().renamePrompt, baseOf(p));
  if(!name || name.trim()===baseOf(p)) return;
  const prog = OMAProgress.start(t().rename, { total: 1, current: p });
  try{
    const dest = await invoke('rename_path',{path:p, newName:name});
    remapBookmarks(p, dest);
    clipboard = clipboard.map(c=>remapPath(c,p,dest)); updateClipInfo();
    const nextCur = isSameOrInside(cur,p) ? remapPath(cur,p,dest) : cur;
    cacheClear();
    await navigate(nextCur, false);
    await renderTree(); await expandTreeTo(cur); loadDisks();
    $('status').textContent = `${t().renamed}: ${dest}`;
    prog.done(dest);
  }
  catch(err){ $('status').textContent=String(err); prog.error(String(err)); }
}
async function deletePaths(paths, permanent){
  const usable = paths.filter(p=>!isProtectedPath(p));
  const protectedPaths = paths.filter(p=>isProtectedPath(p));
  if (!usable.length){
    const msg = t().protectedNote + (protectedPaths.length ? ':\n' + protectedPaths.join('\n') : '');
    $('status').textContent = msg;
    OMAProgress.error(msg);
    return false;
  }
  // The confirmation lists the actual paths, not just a count.
  const shown = usable.slice(0, 100);
  const label = shown.join('\n') +
    (usable.length > shown.length ? `\n${t().morePaths(usable.length - shown.length)}` : '');
  if (!confirm(permanent ? t().confirmPermanent(label) : t().confirmDelete(label))) return false;
  const errors = protectedPaths.map(p=>`${p}: ${t().protectedNote}`);
  let nextCur = cur;
  const prog = OMAProgress.start(permanent ? t().deletePermanent : t().del,
    { total: usable.length, current: usable[0] });
  let doneCount = 0;
  for (const p of usable){
    prog.update(doneCount, usable.length, p);
    try{
      await invoke('delete_path',{path:p, permanent});
      dropBookmarksUnder(p);
      clipboard = clipboard.filter(c=>!isSameOrInside(c,p));
      if (isSameOrInside(nextCur,p)) nextCur = parentOf(p);
    }catch(err){ errors.push(`${p}: ${err}`); }
    doneCount++; prog.update(doneCount, usable.length, p);
  }
  updateClipInfo(); cacheClear();
  await navigate(nextCur, false);
  await renderTree(); await expandTreeTo(cur); loadDisks();
  $('status').textContent = errors.length ? errors.join(' · ') : t().deleted;
  if (errors.length) prog.error(errors.join('\n'));
  else prog.done(`${usable.length} ${t().items}`);
  return true;
}
async function copyPath(p){
  try{
    await navigator.clipboard.writeText(p);
    $('status').textContent = `${t().copied}: ${p}`;
  }catch{ $('status').textContent = p; }
}

$('newFolderBtn').onclick = ()=>createFolderIn(cur);
$('bookmarkBtn').onclick = ()=>addBookmark(cur);
$('cutBtn').onclick = ()=>{
  if (!selected.size){ $('status').textContent=t().selectFirst; return; }
  cutPaths([...selected]);
};
$('pasteBtn').onclick = ()=>pasteInto(cur);
$('renameBtn').onclick = ()=>{
  const p = [...selected][0];
  if (!p){ $('status').textContent=t().selectFirst; return; }
  renamePath(p);
};
async function deleteSelected(permanent){
  if (!selected.size){ $('status').textContent=t().selectFirst; return; }
  await deletePaths([...selected], permanent);
}
$('deleteBtn').onclick = ev => deleteSelected(ev.shiftKey);
$('openBtn').onclick = ()=>{
  const p = [...selected][0] || cur;
  openPath(p);
};

/* ---------- context menus (right pane + left tree/places/bookmarks/disks) ---------- */
let ctxAnchor = null;
function hideCtx(){
  $('ctxMenu').style.display='none';
  if (ctxAnchor) ctxAnchor.classList.remove('ctxActive');
  ctxAnchor = null;
}
function showMenu(x, y, title, items, anchor=null){
  hideCtx();
  ctxAnchor = anchor;
  if (anchor) anchor.classList.add('ctxActive');
  const m = $('ctxMenu');
  m.innerHTML = `<div class="ctxTitle" title="${esc(title)}">${esc(title)}</div>` + items.map((it,i)=>
    it.sep ? '<div class="ctxSep"></div>'
           : `<div class="ctxItem ${it.disabled?'disabled':''} ${it.danger?'danger':''}" data-i="${i}">${esc(it.label)}</div>`
  ).join('');
  m.style.display='block';
  const r = m.getBoundingClientRect();
  m.style.left = Math.max(4, Math.min(x, innerWidth-r.width-4))+'px';
  m.style.top = Math.max(4, Math.min(y, innerHeight-r.height-4))+'px';
  m.querySelectorAll('.ctxItem:not(.disabled)').forEach(el=> el.onclick=ev=>{
    ev.stopPropagation();
    const fn = items[+el.dataset.i].fn;
    hideCtx();
    if (fn) fn();
  });
}
function folderMenuItems(p, kind, opts={}){
  const bookmarked = bookmarks.includes(p);
  const protectedPath = isProtectedPath(p);
  // Places and disks are shortcuts/mounts: never rename/move/delete them
  // from the left pane. Tree and bookmark folders can be managed directly,
  // except "/" and the home folder itself.
  const manageable = (kind==='tree' || kind==='bookmark') && !protectedPath;
  const items = [
    {label:t().openFolder, fn:()=>navigate(p)},
    {label:t().openExternal, fn:()=>openPath(p)},
  ];
  if (kind==='tree' && opts.toggle)
    items.push({label:opts.expanded() ? t().collapse : t().expand, fn:opts.toggle});
  items.push({sep:true});
  items.push(bookmarked
    ? {label:t().removeBookmark, fn:()=>removeBookmark(p)}
    : {label:t().addBookmark, fn:()=>addBookmark(p)});
  items.push({label:t().newFolderInside, fn:()=>createFolderIn(p, true)});
  items.push(clipboard.length
    ? {label:`${t().pasteHere} (${clipboard.length})`, fn:()=>pasteInto(p)}
    : {label:t().pasteEmpty, disabled:true});
  items.push({sep:true});
  items.push({label:t().cutMove, disabled:!manageable, fn:()=>cutPaths([p])});
  items.push({label:t().rename, disabled:!manageable, fn:()=>renamePath(p)});
  items.push({label:t().copyPath, fn:()=>copyPath(p)});
  if (kind==='disk') items.push({label:'⟳ '+t().rescan, fn:()=>rescan()});
  items.push({sep:true});
  items.push({label:t().del, danger:true, disabled:!manageable, fn:()=>deletePaths([p], false)});
  items.push({label:t().deletePermanent, danger:true, disabled:!manageable, fn:()=>deletePaths([p], true)});
  if (!manageable) items.push({sep:true}, {label:(kind==='place'||kind==='disk') ? t().shortcutNote : t().protectedNote, disabled:true});
  return items;
}
function showSideCtx(ev, el, p, kind, opts={}){
  ev.preventDefault();
  ev.stopPropagation();
  showMenu(ev.clientX, ev.clientY, p, folderMenuItems(p, kind, opts), el);
}
function showCtx(x, y, p, isDir){
  const paths = selected.has(p) ? [...selected] : [p];
  const items = [
    {label:t().open, fn:()=> isDir ? navigate(p) : openPath(p)},
  ];
  if (isDir){
    items.push({label:t().openExternal, fn:()=>openPath(p)});
    items.push(bookmarks.includes(p)
      ? {label:t().removeBookmark, fn:()=>removeBookmark(p)}
      : {label:t().addBookmark, fn:()=>addBookmark(p)});
    items.push({label:t().newFolderInside, fn:()=>createFolderIn(p, true)});
    items.push(clipboard.length
      ? {label:`${t().pasteHere} (${clipboard.length})`, fn:()=>pasteInto(p)}
      : {label:t().pasteEmpty, disabled:true});
  }
  items.push({sep:true});
  items.push({label:t().cutMove, disabled:isProtectedPath(p), fn:()=>cutPaths(paths)});
  items.push({label:t().rename, disabled:paths.length!==1 || isProtectedPath(p), fn:()=>renamePath(p)});
  items.push({label:t().copyPath, fn:()=>copyPath(p)});
  items.push({sep:true});
  items.push({label:t().del, danger:true, disabled:isProtectedPath(p), fn:()=>deletePaths(paths,false)});
  items.push({label:t().deletePermanent, danger:true, disabled:isProtectedPath(p), fn:()=>deletePaths(paths,true)});
  showMenu(x, y, paths.length>1 ? `${paths.length} ${t().items}` : p, items);
}
document.addEventListener('click', hideCtx);
document.addEventListener('keydown', e=>{ if(e.key==='Escape') hideCtx(); });
addEventListener('resize', hideCtx);
$('left').addEventListener('scroll', hideCtx, true);
/* Right-click on empty left-pane space acts on the current folder. */
$('left').addEventListener('contextmenu', ev=>{
  if (ev.target.closest('.sideItem,.treeRow,.diskItem') || !cur) return;
  showSideCtx(ev, null, cur, 'tree');
});

/* ---------- header / keys / sorting ---------- */
$('goBtn').onclick = ()=>navigate($('path').value);
$('path').onkeydown = e=>{ if(e.key==='Enter') navigate($('path').value); };
$('upBtn').onclick = ()=>{ const p = cur.replace(/\/[^/]+\/?$/,'')||'/'; navigate(p); };
$('homeBtn').onclick = async ()=>navigate(await invoke('home_path'));
function goBack(){ if(histIdx>0){ histIdx--; navigate(history[histIdx], false); } }
function goForward(){ if(histIdx<history.length-1){ histIdx++; navigate(history[histIdx], false); } }
$('backBtn').onclick = goBack;
$('fwdBtn').onclick = goForward;
/* Mouse side buttons: button 3 = back, button 4 = forward.
   WebKitGTK reports them as ordinary MouseEvents; swallow the press so
   the webview does not also try its own history navigation. */
for (const type of ['mousedown','mouseup','auxclick']){
  document.addEventListener(type, e=>{
    if (e.button===3 || e.button===4){
      e.preventDefault();
      if (type==='mousedown') (e.button===3 ? goBack : goForward)();
    }
  }, true);
}
$('viewListBtn').onclick = ()=>setViewMode('list');
$('viewTreeBtn').onclick = ()=>setViewMode('treemap');
/* Re-layout TreeMap tiles when the pane size changes. */
let listScrollQueued = false;
$('tableWrap').addEventListener('scroll', ()=>{
  if (viewMode!=='list' || listScrollQueued) return;
  listScrollQueued = true;
  const run = ()=>{ if (!listScrollQueued) return; listScrollQueued = false; renderRows(); };
  requestAnimationFrame(run);
  setTimeout(run, 50);   // fallback if rAF is throttled while scrolling
});
let treemapResizeTimer = null;
new ResizeObserver(()=>{
  if (viewMode!=='treemap') return;
  clearTimeout(treemapResizeTimer);
  treemapResizeTimer = setTimeout(()=>renderRows(), 80);
}).observe($('treemapWrap'));
$('calcSizes').onchange = ()=>{ syncMenuChecks(); renderRows(); if($('calcSizes').checked) fillSizes(navGen); };
$('showHidden').onchange = ()=>{ syncMenuChecks(); renderRows(true); renderTree(); };
$('disksRefresh').onclick = rescan;
$('langToggle').onclick = ()=>{
  lang = lang==='ko' ? 'en' : 'ko';   // 한국어 ON = ko, OFF = English
  storageSet('bufflotree-lang', lang);
  applyLang(); renderRows();
};
$('theme').onchange = ()=>{ applyTheme($('theme').value); renderRows(); };
[['thName','name'],['thSize','size'],['thPct','size'],['thFiles','files'],['thModified','modified']].forEach(([id,key])=>{
  $(id).onclick = ()=>{
    if (sortKey===key && id!=='thPct') sortAsc=!sortAsc;
    else { sortKey=key; sortAsc = key==='name'; }   // size/files/date: largest/newest first
    renderRows(true);
  };
});
document.addEventListener('keydown', e=>{
  if (e.target.tagName==='INPUT' || e.target.tagName==='SELECT') return;
  if (e.altKey && e.key==='ArrowLeft'){ e.preventDefault(); goBack(); }
  else if (e.altKey && e.key==='ArrowRight'){ e.preventDefault(); goForward(); }
  else if (e.key==='F5' || ((e.ctrlKey||e.metaKey) && e.key.toLowerCase()==='r')){ e.preventDefault(); rescan(); }
  else if (e.key==='Delete') deleteSelected(e.shiftKey);
  else if ((e.ctrlKey||e.metaKey) && e.key.toLowerCase()==='x') $('cutBtn').click();
  else if ((e.ctrlKey||e.metaKey) && e.key.toLowerCase()==='v') $('pasteBtn').click();
  else if (e.key==='F2') $('renameBtn').click();
  else if (e.key==='Backspace') $('upBtn').click();
});


/* ---------- v12 menubar: File / Edit / Tools / Help ---------- */
function syncMenuChecks(){
  const c=$('mCalcCheck'), h=$('mHiddenCheck');
  if (c) c.textContent = $('calcSizes').checked ? '☑' : '☐';
  if (h) h.textContent = $('showHidden').checked ? '☑' : '☐';
}
function closeMenus(){ document.querySelectorAll('#menubar .menu.open').forEach(m=>m.classList.remove('open')); }
function menuAction(act){
  const sel = [...selected][0];
  switch(act){
    case 'newFolder': createFolderIn(cur); break;
    case 'bookmark': addBookmark(cur); break;
    case 'open': openPath(sel || cur); break;
    case 'openExternal': openPath(cur); break;
    case 'rescan': rescan(); break;
    case 'cut': $('cutBtn').click(); break;
    case 'paste': pasteInto(cur); break;
    case 'rename': $('renameBtn').click(); break;
    case 'copyPath': copyPath(sel || cur); break;
    case 'delete': deleteSelected(false); break;
    case 'deletePermanent': deleteSelected(true); break;
    case 'calcSizes': { const cb=$('calcSizes'); cb.checked=!cb.checked; cb.onchange(); break; }
    case 'showHidden': { const cb=$('showHidden'); cb.checked=!cb.checked; cb.onchange(); break; }
    case 'largest': openAnalysis('largest'); break;
    case 'duplicates': openAnalysis('duplicates'); break;
    case 'types': openAnalysis('types'); break;
    case 'oldest': openAnalysis('oldest'); break;
    case 'cleanup': openAnalysis('cleanup'); break;
    case 'snapshot': openAnalysis('snapshot'); break;
    case 'exportList': doExport('csv'); break;
    case 'reportHtml': doExport('html'); break;
    case 'reportPdf': doExport('pdf'); break;
    case 'smart': showSmart(); break;
    case 'checkUpdate': checkUpdate(true); break;
    case 'updateSettings': updateSettings(); break;
    case 'exportLog': exportLog(); break;
    case 'settingsBackup': backupSettings(); break;
    case 'settingsRestore': restoreSettings(); break;
    case 'viewList': setViewMode('list'); break;
    case 'viewTree': setViewMode('treemap'); break;
    case 'help': alert(t().helpText); break;
    case 'about': alert(t().aboutText); break;
  }
}
document.querySelectorAll('#menubar .menu > button').forEach(btn=>{
  btn.onclick = ev=>{
    ev.stopPropagation();
    const menu = btn.parentElement, wasOpen = menu.classList.contains('open');
    closeMenus();
    if (!wasOpen){ syncMenuChecks(); menu.classList.add('open'); }
  };
  btn.onmouseenter = ()=>{
    if (document.querySelector('#menubar .menu.open')){
      closeMenus(); syncMenuChecks(); btn.parentElement.classList.add('open');
    }
  };
});
document.querySelectorAll('#menubar .dropdown button[data-act]').forEach(btn=>{
  btn.onclick = ev=>{ ev.stopPropagation(); closeMenus(); menuAction(btn.dataset.act); };
});
document.addEventListener('click', closeMenus);
document.addEventListener('keydown', e=>{ if(e.key==='Escape') closeMenus(); });

/* ---------- v16/v17/v18 analysis: largest / duplicates / types / oldest /
   cleanup / snapshots / export ---------- */
let analysisKind = null;  // largest|duplicates|types|oldest|cleanup|snapshot
let analysisData = null;          // last result from Rust
let analysisEpoch = 0;
let analysisChecked = new Set();

function openAnalysis(kind){
  analysisKind = kind;
  viewMode = 'analysis';
  $('analysisRoot').textContent = cur;
  $('analysisRoot').title = cur;
  for (const [id,k] of [['runLargestBtn','largest'],['runDupBtn','duplicates'],
      ['runTypesBtn','types'],['runOldestBtn','oldest'],
      ['runCleanupBtn','cleanup'],['runSnapshotBtn','snapshot']])
    $(id).classList.toggle('active', kind===k);
  $('limitWrap').style.display = (kind==='largest'||kind==='oldest') ? '' : 'none';
  $('minSize').parentElement.style.display =
    (kind==='largest'||kind==='duplicates') ? '' : 'none';
  $('ageWrap').hidden = kind!=='oldest';
  $('snapshotCtl').hidden = kind!=='snapshot';
  if (kind==='duplicates' && $('minSize').value==='0') $('minSize').value='1048576';
  updateViewButtons();
  if (kind==='snapshot'){ loadSnapshots(); return; }
  renderAnalysis();
  runAnalysis();
}
async function loadSnapshots(selectId){
  try{
    const list = await invoke('snapshot_list');
    $('snapSel').innerHTML = list.map(m=>
      `<option value="${esc(m.id)}">${esc(fmtDate(m.created))} · ${esc(m.root)} · ${fmt(m.total_bytes)}</option>`).join('');
    if (selectId) $('snapSel').value = selectId;
    if (!list.length){
      analysisData = null;
      $('analysisSummary').textContent = t().snapNone;
      $('analysisRows').innerHTML = '';
      $('selectExtrasBtn').hidden = true;
      $('trashSelectedBtn').hidden = true;
    } else if (analysisData?.diffs) renderAnalysis();
    else $('analysisSummary').textContent = t().snapNone;
  }catch(err){ $('analysisSummary').textContent = String(err); }
}
function closeAnalysis(){
  cancelAnalysis();
  viewMode = storageGet('bufflotree-view') === 'treemap' ? 'treemap' : 'list';
  updateViewButtons();
  renderRows();
}
function cancelAnalysis(){
  analysisEpoch++;
  invoke('cancel_analysis', {epoch: analysisEpoch}).catch(()=>{});
  $('cancelAnalysisBtn').hidden = true;
}
async function runAnalysis(){
  if (!cur) return;
  const kind = analysisKind;
  const epoch = ++analysisEpoch;
  $('analysisRoot').textContent = cur;
  $('cancelAnalysisBtn').hidden = false;
  $('analysisSummary').textContent = t().scanningFiles;
  const titles = {largest:t().mLargest, duplicates:t().mDuplicates, types:t().mTypes,
    oldest:t().mOldest, cleanup:t().mCleanup, snapshot:t().mSnapshot};
  const prog = OMAProgress.start(titles[kind] || t().analysis, { current: cur });
  analysisProgressHandler = payload => {
    if (!payload || payload.epoch !== epoch) return;
    const phase = [t().scanningFiles, t().sampleHash, t().fullHash][payload.phase] || '';
    if (payload.total > 0) prog.update(payload.done, payload.total, phase);
    else prog.update(payload.done, 0, phase);
    $('analysisSummary').textContent =
      `${phase} · ${payload.done}${payload.total ? ' / ' + payload.total : ''}`;
  };
  try{
    const minSize = Number($('minSize').value) || 0;
    if (kind==='largest'){
      analysisData = await invoke('largest_files',
        {path: cur, limit: Number($('limitSel').value) || 200, minSize, epoch});
    } else if (kind==='duplicates'){
      analysisData = await invoke('find_duplicates', {path: cur, minSize, epoch});
    } else if (kind==='types'){
      analysisData = await invoke('type_stats', {path: cur, epoch});
    } else if (kind==='oldest'){
      analysisData = await invoke('oldest_files',
        {path: cur, limit: Number($('limitSel').value) || 200,
         minAgeDays: Number($('ageSel').value) || 0, epoch});
    } else if (kind==='cleanup'){
      analysisData = await invoke('cleanup_scan', {path: cur, epoch});
    } else {
      return;
    }
    if (epoch !== analysisEpoch) return;
    analysisChecked.clear();
    renderAnalysis();
    prog.done($('analysisSummary').textContent);
  }catch(err){
    if (epoch !== analysisEpoch || String(err)==='cancelled'){
      $('analysisSummary').textContent = t().analysisCancelled;
      prog.hide();
    } else {
      $('analysisSummary').textContent = String(err);
      prog.error(String(err));
    }
  } finally {
    if (epoch === analysisEpoch){
      $('cancelAnalysisBtn').hidden = true;
      analysisProgressHandler = null;
    }
  }
}
function renderAnalysis(){
  const rows = $('analysisRows');
  const isDup = analysisKind==='duplicates';
  const isCleanup = analysisKind==='cleanup';
  $('selectExtrasBtn').hidden =
    !(isDup && analysisData?.groups?.length) && !(isCleanup && analysisData?.items?.length);
  $('selectExtrasLbl').textContent = isCleanup ? t().selectAll : t().selectExtras;
  $('trashSelectedBtn').hidden = !(isDup||isCleanup) || !analysisChecked.size;
  if (!analysisData){
    if (analysisKind!=='snapshot') $('analysisSummary').textContent = t().noResults;
    rows.innerHTML = '';
    return;
  }
  const pctBar = (size,total)=> total && size!=null
    ? `<div class="bar" style="width:${Math.max(size*100/total,0.5)}%"></div>${(size*100/total).toFixed(1)}%` : '';
  if (analysisKind==='types'){
    const d = analysisData;
    $('analysisSummary').textContent =
      t().typesDone(d.types.length, d.scanned.toLocaleString(), fmt(d.total_bytes)) + ` · ${cur}\n` +
      d.categories.map(c=>`${t().catNames[c.category]||c.category} ${fmt(c.size)} (${c.count.toLocaleString()})`).join(' · ') + reportText(d.report);
    rows.innerHTML = d.types.map(x=>`<tr>
      <td></td><td>${fmt(x.size)}</td>
      <td>.${esc(x.ext)} · ${esc(t().catNames[x.category]||x.category)}</td>
      <td>${x.count.toLocaleString()} ${t().items} ${pctBar(x.size,d.total_bytes)}</td></tr>`).join('');
  } else if (analysisKind==='oldest'){
    const d = analysisData;
    $('analysisSummary').textContent =
      t().oldestDone(d.files.length, d.scanned.toLocaleString(), fmt(d.total_bytes)) + ` · ${cur}\n` +
      d.buckets.filter(b=>b.count).map(b=>
        `${t().ageBuckets[b.key]||b.key} ${b.count.toLocaleString()} · ${fmt(b.size)}`).join(' · ') + reportText(d.report);
    const now = Date.now()/1000;
    rows.innerHTML = d.files.map(f=>`<tr data-p="${esc(f.path)}">
      <td></td><td>${fmt(f.size)}</td>
      <td title="${esc(f.path)}">${esc(f.path)}${f.is_symlink?' 🔗':''}</td>
      <td>${fmtDate(f.modified)} · ${esc(t().ageDays(Math.max(0,Math.floor((now-(f.modified||now))/86400))))}</td></tr>`).join('');
  } else if (isCleanup){
    const d = analysisData;
    const reclaim = d.summary.reduce((a,x)=>a+x.size,0);
    const count = d.summary.reduce((a,x)=>a+x.count,0);
    $('analysisSummary').textContent =
      t().cleanupDone(count.toLocaleString(), fmt(reclaim), d.scanned.toLocaleString()) +
      (d.truncated ? ' ' + t().truncatedNote : '') + ` · ${cur}\n` +
      d.summary.filter(x=>x.count).map(x=>
        `${t().cleanupKinds[x.kind]||x.kind} ${x.count.toLocaleString()} · ${fmt(x.size)}`).join(' · ') +
      (d.protected_excluded ? `\n${t().protectedExcluded(d.protected_excluded.toLocaleString())}` : '') +
      reportText(d.report);
    rows.innerHTML = d.items.map(i=>`<tr data-p="${esc(i.path)}">
      <td><input type="checkbox" class="dupCheck" data-p="${esc(i.path)}" ${analysisChecked.has(i.path)?'checked':''}></td>
      <td>${fmt(i.size)}</td><td title="${esc(i.path)}">${esc(i.path)}</td>
      <td>${esc(t().cleanupKinds[i.kind]||i.kind)}</td></tr>`).join('');
    rows.querySelectorAll('.dupCheck').forEach(cb=>{
      cb.onclick = ev=>{
        ev.stopPropagation();
        if (cb.checked && isProtectedPath(cb.dataset.p)){
          cb.checked = false;
          $('status').textContent = `${t().protectedNote}: ${cb.dataset.p}`;
          return;
        }
        cb.checked ? analysisChecked.add(cb.dataset.p) : analysisChecked.delete(cb.dataset.p);
        $('trashSelectedBtn').hidden = !analysisChecked.size;
      };
    });
  } else if (analysisKind==='snapshot'){
    const d = analysisData;
    if (!d.diffs){ rows.innerHTML=''; return; }
    $('analysisSummary').textContent =
      t().snapCompareDone(d.changed.toLocaleString(), fmt(d.meta.total_bytes),
        fmt(d.total_bytes), fmtDate(d.meta.created)) + ` · ${d.meta.root}` +
      reportText(d.report) + reportText(d.meta.report);
    rows.innerHTML = d.diffs.map(x=>`<tr data-p="${esc(x.path)}">
      <td></td>
      <td class="${x.delta>0?'deltaUp':x.delta<0?'deltaDown':''}">${x.delta>0?'+':x.delta<0?'−':''}${fmt(Math.abs(x.delta))}</td>
      <td title="${esc(x.path)}">${esc(x.path)}</td>
      <td>${esc(t().snapKinds[x.kind]||x.kind)} · ${fmt(x.old_size)} → ${fmt(x.new_size)} · ${x.old_files} → ${x.new_files} ${t().files}</td></tr>`).join('');
  } else if (!isDup){
    const d = analysisData;
    $('analysisSummary').textContent =
      t().largestDone(d.files.length, d.scanned.toLocaleString(), fmt(d.total_bytes)) + ` · ${cur}` + reportText(d.report);
    rows.innerHTML = d.files.map(f=>`<tr data-p="${esc(f.path)}">
      <td></td><td>${fmt(f.size)}</td>
      <td title="${esc(f.path)}">${esc(f.path)}${f.is_symlink?' 🔗':''}</td>
      <td>${fmtDate(f.modified)}</td></tr>`).join('');
  } else {
    const d = analysisData;
    $('analysisSummary').textContent =
      t().dupDone(d.groups.length, fmt(d.wasted_total), d.scanned.toLocaleString(), d.candidates.toLocaleString()) +
      (d.truncated ? ' ' + t().truncatedNote : '') + ` · ${cur}` + reportText(d.report);
    let html = '';
    for (const g of d.groups){
      html += `<tr class="groupHead"><td></td><td>${fmt(g.wasted)}</td>
        <td>${esc(t().dupGroup(g.files.length, fmt(g.size), fmt(g.wasted)))}</td>
        <td title="${esc(g.hash)}">${esc(g.hash.slice(0,12))}…</td></tr>`;
      for (const f of g.files){
        html += `<tr data-p="${esc(f)}">
          <td><input type="checkbox" class="dupCheck" data-p="${esc(f)}" ${analysisChecked.has(f)?'checked':''}></td>
          <td>${fmt(g.size)}</td><td title="${esc(f)}">${esc(f)}</td><td></td></tr>`;
      }
    }
    rows.innerHTML = html;
    const groupOf = new Map();
    for (const g of d.groups) for (const f of g.files) groupOf.set(f, g);
    rows.querySelectorAll('.dupCheck').forEach(cb=>{
      cb.onclick = ev=>{
        ev.stopPropagation();
        if (cb.checked){
          // Keep at least one copy per group: checking the last
          // remaining copy is refused, with the kept path shown.
          const g = groupOf.get(cb.dataset.p);
          const trial = new Set(analysisChecked); trial.add(cb.dataset.p);
          if (dupGroupFullyChecked(g, trial)){
            cb.checked = false;
            $('status').textContent = t().dupKeepOne(cb.dataset.p);
            OMAProgress.error(t().dupKeepOne(cb.dataset.p));
            return;
          }
          analysisChecked.add(cb.dataset.p);
        } else analysisChecked.delete(cb.dataset.p);
        $('trashSelectedBtn').hidden = !analysisChecked.size;
      };
    });
  }
  rows.querySelectorAll('tr[data-p]').forEach(tr=>{
    tr.onclick = ()=>{ selected = new Set([tr.dataset.p]); };
    tr.ondblclick = ()=>navigate(parentOf(tr.dataset.p));
    tr.oncontextmenu = ev=>{
      ev.preventDefault();
      selected = new Set([tr.dataset.p]);
      showCtx(ev.clientX, ev.clientY, tr.dataset.p, false);
    };
  });
}
$('largestBtn').onclick = ()=>openAnalysis('largest');
$('dupBtn').onclick = ()=>openAnalysis('duplicates');
$('typesBtn').onclick = ()=>openAnalysis('types');
$('oldestBtn').onclick = ()=>openAnalysis('oldest');
$('cleanupBtn').onclick = ()=>openAnalysis('cleanup');
$('snapshotBtn').onclick = ()=>openAnalysis('snapshot');
$('runLargestBtn').onclick = ()=>openAnalysis('largest');
$('runDupBtn').onclick = ()=>openAnalysis('duplicates');
$('runTypesBtn').onclick = ()=>openAnalysis('types');
$('runOldestBtn').onclick = ()=>openAnalysis('oldest');
$('runCleanupBtn').onclick = ()=>openAnalysis('cleanup');
$('runSnapshotBtn').onclick = ()=>openAnalysis('snapshot');
$('snapSaveBtn').onclick = async ()=>{
  const epoch = ++analysisEpoch;
  $('cancelAnalysisBtn').hidden = false;
  const prog = OMAProgress.start(t().mSnapshot, { current: cur });
  analysisProgressHandler = payload => {
    if (!payload || payload.epoch !== epoch) return;
    prog.update(payload.done, 0, t().scanningFiles);
    $('analysisSummary').textContent = `${t().scanningFiles} · ${payload.done}`;
  };
  try{
    const meta = await invoke('snapshot_save', {path: cur, name: cur, epoch});
    analysisData = null;
    await loadSnapshots(meta.id);
    $('analysisSummary').textContent = t().snapSaved(meta.root, fmt(meta.total_bytes)) + reportText(meta.report);
    prog.done($('analysisSummary').textContent);
  }catch(err){
    if (String(err)==='cancelled') prog.hide();
    else { $('analysisSummary').textContent = String(err); prog.error(String(err)); }
  } finally { $('cancelAnalysisBtn').hidden = true; analysisProgressHandler = null; }
};
$('snapCompareBtn').onclick = async ()=>{
  const id = $('snapSel').value;
  if (!id) return;
  const epoch = ++analysisEpoch;
  $('cancelAnalysisBtn').hidden = false;
  $('analysisSummary').textContent = t().scanningFiles;
  const prog = OMAProgress.start(t().mSnapshot, { current: cur });
  analysisProgressHandler = payload => {
    if (!payload || payload.epoch !== epoch) return;
    prog.update(payload.done, 0, t().scanningFiles);
    $('analysisSummary').textContent = `${t().scanningFiles} · ${payload.done}`;
  };
  try{
    analysisData = await invoke('snapshot_compare', {id, epoch});
    if (epoch !== analysisEpoch) return;
    renderAnalysis();
    prog.done($('analysisSummary').textContent);
  }catch(err){
    if (epoch !== analysisEpoch || String(err)==='cancelled') prog.hide();
    else { $('analysisSummary').textContent = String(err); prog.error(String(err)); }
  } finally {
    if (epoch === analysisEpoch){
      $('cancelAnalysisBtn').hidden = true;
      analysisProgressHandler = null;
    }
  }
};
$('snapDeleteBtn').onclick = async ()=>{
  const id = $('snapSel').value;
  if (!id) return;
  try{
    await invoke('snapshot_delete', {id});
    analysisData = null;
    await loadSnapshots();
    $('status').textContent = t().snapDeleted;
  }catch(err){ $('analysisSummary').textContent = String(err); }
};
$('cancelAnalysisBtn').onclick = cancelAnalysis;
$('closeAnalysisBtn').onclick = closeAnalysis;
$('selectExtrasBtn').onclick = ()=>{
  analysisChecked.clear();
  if (analysisKind==='cleanup'){
    for (const i of analysisData?.items || [])
      if (!isProtectedPath(i.path)) analysisChecked.add(i.path);
  } else {
    // Extras = every copy except the first, which is always kept.
    for (const g of analysisData?.groups || [])
      for (const f of g.files.slice(1)) analysisChecked.add(f);
  }
  renderAnalysis();
};
$('trashSelectedBtn').onclick = async ()=>{
  if (!analysisChecked.size) return;
  if (analysisKind==='duplicates'){
    const kept = enforceDupKeepOne(analysisData?.groups || [], analysisChecked);
    if (kept.length){
      renderAnalysis();
      alert(t().dupKeepOne(kept.join('\n')));
    }
    if (!analysisChecked.size) return;
  }
  const proceeded = await deletePaths([...analysisChecked], false);
  if (!proceeded) return;   // cancelled: keep the selection
  analysisChecked.clear();
  runAnalysis();
};
$('filter').addEventListener('input', ()=>renderRows(true));

/* Export: current list or analysis results as CSV / JSON / HTML into
   ~/Downloads (Rust writes it, never overwriting). */
function exportRows(){
  if (viewMode==='analysis' && analysisData){
    if (analysisKind==='largest' || analysisKind==='oldest')
      return analysisData.files.map(f=>({path:f.path, size:f.size, modified:f.modified||''}));
    if (analysisKind==='types')
      return analysisData.types.map(x=>({ext:x.ext, category:x.category, count:x.count, size:x.size}));
    if (analysisKind==='cleanup')
      return analysisData.items.map(i=>({path:i.path, size:i.size, kind:i.kind}));
    if (analysisKind==='snapshot')
      return (analysisData.diffs||[]).map(x=>({path:x.path, delta:x.delta,
        old_size:x.old_size, new_size:x.new_size, kind:x.kind}));
    const out = [];
    for (const g of analysisData.groups)
      for (const f of g.files) out.push({path:f, size:g.size, hash:g.hash, wasted:g.wasted});
    return out;
  }
  return visibleEntries().map(e=>({
    name:e.name, path:e.path, type:e.is_dir?'folder':'file',
    size:entrySize(e) ?? '', files:e.is_dir ? (sizeCache.get(e.path)?.files ?? '') : 1,
    modified:e.modified || '',
  }));
}
function exportCols(rows){
  if (rows.length) return Object.keys(rows[0]);
  // Empty export still gets a header row naming the columns.
  if (viewMode==='analysis'){
    if (analysisKind==='largest' || analysisKind==='oldest') return ['path','size','modified'];
    if (analysisKind==='types') return ['ext','category','count','size'];
    if (analysisKind==='cleanup') return ['path','size','kind'];
    if (analysisKind==='snapshot') return ['path','delta','old_size','new_size','kind'];
    return ['path','size','hash','wasted'];
  }
  return ['name','path','type','size','files','modified'];
}
function reportHtml(rows){
  const cols = exportCols(rows);
  const totalSize = rows.reduce((a,r)=>a+(Number(r.size)||0),0);
  return '<!doctype html><html lang="'+lang+'"><head><meta charset="utf-8">' +
    '<title>'+esc(t().reportTitle)+'</title><style>' +
    'body{font-family:sans-serif;margin:24px;color:#222}table{border-collapse:collapse;width:100%}' +
    'th,td{border:1px solid #ccc;padding:4px 8px;text-align:left;font-size:13px;word-break:break-all}' +
    'th{background:#eee}h1{font-size:20px}.meta{color:#555;margin-bottom:12px}</style></head><body>' +
    '<h1>'+esc(t().reportTitle)+'</h1><div class="meta">' +
    esc(t().folder)+': '+esc(cur)+'<br>'+esc(t().generated)+': '+esc(new Date().toLocaleString()) +
    '<br>'+esc(t().rows)+': '+rows.length+' · '+esc(t().size)+': '+esc(fmt(totalSize))+'</div>' +
    '<table><tr>'+cols.map(c=>'<th>'+esc(c)+'</th>').join('')+'</tr>' +
    rows.map(r=>'<tr>'+cols.map(c=>'<td>'+esc(r[c])+'</td>').join('')+'</tr>').join('') +
    '</table></body></html>';
}
async function doExport(format){
  const rows = exportRows();
  const stamp = new Date().toISOString().slice(0,19).replace(/[:T]/g,'-');
  const base = viewMode==='analysis' ? `omatree-${analysisKind}-${stamp}` : `omatree-list-${stamp}`;
  try{
    if (format==='pdf'){
      const r = await invoke('export_pdf', {name:`${base}.pdf`, html:reportHtml(rows)});
      $('status').textContent = t().pdfDone(r.path, r.method);
      OMAProgress.done(t().pdfDone(r.path, r.method));
      return;
    }
    let content;
    if (format==='json'){
      content = JSON.stringify({folder:cur, exported:new Date().toISOString(), rows}, null, 2);
    } else if (format==='html'){
      content = reportHtml(rows);
    } else {
      const cols = exportCols(rows);
      const cell = v => `"${String(v ?? '').replace(/"/g,'""')}"`;
      // UTF-8 BOM so Excel on Korean Windows does not garble
      // Korean file names when the CSV is double-clicked.
      content = '\ufeff' + cols.join(',') + '\n' +
        (rows.length ? rows.map(r=>cols.map(c=>cell(r[c])).join(',')).join('\n') + '\n' : '');
    }
    const path = await invoke('export_file', {name:`${base}.${format}`, content});
    $('status').textContent = t().exported(path);
    OMAProgress.done(t().exported(path));
  }catch(err){
    $('status').textContent = String(err);
    OMAProgress.error(String(err));
    logError('export: '+err);
  }
}
$('exportBtn').onclick = ()=>doExport('csv');
$('exportAnalysisBtn').onclick = ()=>doExport($('exportFmt').value);


/* ---------- v21: SMART / update check / error log / settings ---------- */
function logError(message){
  invoke('log_append', {level:'ERROR', message:String(message)}).catch(()=>{});
}
window.addEventListener('error', e=>{
  const msg = e.message || 'window error';
  logError(msg);
  $('status').textContent = msg;
  OMAProgress.error(msg);
});
window.addEventListener('unhandledrejection', e=>{
  const msg = String(e.reason?.message || e.reason);
  logError('unhandled: ' + msg);
  $('status').textContent = msg;
  OMAProgress.error(msg);
});

const smartCache = new Map();   // device -> SmartStatus
async function smartFor(device){
  if (!smartCache.has(device)){
    try{ smartCache.set(device, await invoke('smart_status', {device})); }
    catch(err){ smartCache.set(device, {device, available:false, ok:null, summary:String(err), details:''}); }
  }
  return smartCache.get(device);
}
async function showSmart(){
  if (!diskList.length){ alert(t().smartNone); return; }
  const lines = [];
  for (const d of diskList){
    const s = await smartFor(d.device);
    lines.push(`${d.mount} (${s.device})\n  ${s.summary}`);
    if (s.ok === false) logError('SMART failed: '+s.device+' '+s.summary);
  }
  alert(t().smartTitle+'\n\n'+lines.join('\n\n'));
  renderDisks();
}
/* SMART badge on each disk row (filled in after render, cached). */
async function fillSmartBadges(){
  for (const el of document.querySelectorAll('#disks .diskItem')){
    const d = diskList.find(x=>x.mount===el.dataset.p);
    if (!d || el.querySelector('.smartBadge')) continue;
    const s = await smartFor(d.device);
    if (!el.isConnected) continue;
    const badge = document.createElement('div');
    badge.className = 'smartBadge' + (s.ok===false ? ' bad' : s.ok===true ? ' good' : '');
    badge.textContent = s.ok===false ? '⚠ SMART' : s.ok===true ? '✔ SMART' : 'SMART ?';
    badge.title = s.summary;
    el.appendChild(badge);
  }
}

function updateSettings(){
  const curUrl = storageGet('bufflotree-update-url') || '';
  const url = prompt(t().updateUrlPrompt, curUrl);
  if (url === null) return;
  if (validateSettingValue('bufflotree-update-url', url.trim()) === null){
    alert(t().updateFailed('URL must start with http:// or https://'));
    return;
  }
  storageSet('bufflotree-update-url', url.trim());
  if (url.trim())
    storageSet('bufflotree-update-on-start', confirm(t().updateOnStartPrompt) ? '1' : '0');
}
async function checkUpdate(manual){
  const url = (storageGet('bufflotree-update-url') || '').trim();
  if (!url){ if (manual) alert(t().updateNoUrl); return; }
  try{
    const r = await invoke('check_update', {url});
    if (r.newer) alert(t().updateNewer(r.current, r.latest, r.notes, r.download_url));
    else if (manual) alert(t().updateLatest(r.current, r.latest));
  }catch(err){
    logError('update check: '+err);
    if (manual) alert(t().updateFailed(err));
  }
}
async function exportLog(){
  if (!confirm(t().logConsent)) return;
  try{
    const path = await invoke('log_export');
    $('status').textContent = t().logExported(path);
  }catch(err){ alert(String(err)); }
}
function collectSettings(){
  const raw = {};
  try{
    for (let i=0;i<localStorage.length;i++){
      const k = localStorage.key(i);
      if (k && (k.startsWith('bufflotree-') || k.startsWith('bufflodisk-')))
        raw[k] = storageGet(k);
    }
  }catch(err){ logError('collect settings: '+err); }
  // Only valid values go into a backup, so restoring it can never
  // reintroduce a broken setting.
  const validated = validateSettingsData({settings: raw});
  return {app:'OMA-Tree', version:'0.23.0', exported:new Date().toISOString(),
          settings: validated ? validated.settings : {}};
}
async function backupSettings(){
  try{
    const path = await invoke('settings_backup', {content:JSON.stringify(collectSettings(), null, 2)});
    $('status').textContent = t().settingsBackedUp(path);
  }catch(err){ alert(String(err)); logError('settings backup: '+err); }
}
async function restoreSettings(){
  try{
    const list = await invoke('settings_backups');
    if (!list.length){ alert(t().settingsNoBackup); return; }
    const pick = prompt(t().settingsPick(list.map((n,i)=>`${i+1}. ${n}`).join('\n')), '1');
    if (pick === null) return;
    const name = list[Number(pick)-1];
    if (!name) return;
    let data;
    try{ data = JSON.parse(await invoke('settings_restore', {name})); }
    catch(err){ alert(t().settingsInvalid + '\n' + err); logError('settings restore: '+err); return; }
    const validated = validateSettingsData(data);
    if (!validated){
      alert(t().settingsInvalid);
      logError('settings restore: invalid structure in ' + name);
      return;
    }
    const entries = Object.entries(validated.settings);
    if (!entries.length && validated.skipped.length){
      alert(t().settingsInvalid + '\n' + t().settingsSkipped(validated.skipped.join(', ')));
      return;
    }
    // Apply only validated string values; broken ones are skipped
    // and reported, never written into storage.
    for (const [k,v] of entries) storageSet(k, v);
    alert(t().settingsRestored +
      (validated.skipped.length ? '\n' + t().settingsSkipped(validated.skipped.join(', ')) : ''));
  }catch(err){ alert(String(err)); logError('settings restore: '+err); }
}

/* Startup: places + tree roots + home listing only. No scan. */
applyLang();
if (settingsWarnings.length){
  const msg = t().settingsCorrupt([...new Set(settingsWarnings)].join(', '));
  $('status').textContent = msg;
  OMAProgress.error(msg);
  logError(msg);
}
loadDisks();
renderPlaces();
renderTree();
invoke('home_path').then(p=>{ homePath=p; navigate(p); });
if (storageGet('bufflotree-update-on-start')==='1') checkUpdate(false);

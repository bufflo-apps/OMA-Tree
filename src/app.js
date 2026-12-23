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
    rescan:'Rescan',rescanning:'Rescanning…',rescanned:'Rescanned — cache cleared',
    openExternal:'Open in file manager',expand:'▶ Expand',collapse:'▼ Collapse',
    newFolderInside:'📁＋ New folder inside',pasteHere:'📋 Paste here',pasteEmpty:'📋 Paste here (nothing cut)',
    cutMove:'✂ Cut (move)',copyPath:'Copy path',copied:'Path copied',
    deletePermanent:'🗑 Delete permanently…',listView:'List',treemapView:'TreeMap',
    treemapHint:'TreeMap: tile area = size, largest first. Double-click a folder to open it.',
    themeDark:'Dark',themeCalm:'Calm',themeNames:{'dark-green':'Dark Green',navy:'Navy','dark-gray':'Dark Gray',caramel:'Cafe Caramel','light-gray':'Light Gray',slate:'Slate Blue'},
    moreItems:n=>`+${n} more (see List view)`,emptyFolder:'(empty folder)',protectedNote:'Protected folder — rename/move/delete disabled',shortcutNote:'Shortcut/mount — rename/move/delete disabled',
    menuFile:'File',menuEdit:'Edit',menuTools:'Tools',menuHelp:'Help',mBookmark:'Bookmark current folder',
    mOpen:'Open selected',mHiddenFiles:'Hidden files',mViewList:'List view',mViewTree:'TreeMap view',
    mRescanDisks:'Rescan disks & folders',mHelp:'How it works',mAbout:'About OMA-Tree',
    helpText:'OMA-Tree — fast explorer + folder-size TreeMap.\n\n• Left: disks (free/used/total), places, bookmarks, folder tree.\n• The row above the list: ← → ↑ Home, path input + Go, and the current disk free space.\n• Folder sizes calculate in the background; Rescan (F5) clears the cache and re-reads disks.\n• Move: drag & drop, or Cut (Ctrl+X) + Paste (Ctrl+V). Rename F2, Delete = Trash, Shift+Delete = permanent.\n• TreeMap view: tile area = size, largest first.\n• Top right: 한국어 ON/OFF toggle and 🎨 theme.',
    aboutText:'OMA-Tree v0.13.0 (omatree-v14)\nFast file explorer + folder-size TreeMap, split from BuffloBox.'},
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
    rescan:'재스캔',rescanning:'재스캔 중…',rescanned:'재스캔했어요 — 캐시 비움',
    openExternal:'시스템 탐색기로 열기',expand:'▶ 펼치기',collapse:'▼ 접기',
    newFolderInside:'📁＋ 안에 새 폴더',pasteHere:'📋 여기에 붙여넣기',pasteEmpty:'📋 여기에 붙여넣기 (잘라낸 것 없음)',
    cutMove:'✂ 잘라내기 (이동)',copyPath:'경로 복사',copied:'경로를 복사했어요',
    deletePermanent:'🗑 영구 삭제…',listView:'목록',treemapView:'TreeMap',
    treemapHint:'TreeMap: 타일 넓이 = 용량, 큰 것부터 앞쪽. 폴더는 더블클릭으로 열기.',
    themeDark:'어두운',themeCalm:'차분한',themeNames:{'dark-green':'다크그린',navy:'곤색','dark-gray':'다크그레이',caramel:'카페 카라멜','light-gray':'연한그레이',slate:'슬레이트 블루'},
    moreItems:n=>`+${n}개 더 (목록 보기에서 확인)`,emptyFolder:'(빈 폴더)',protectedNote:'보호된 폴더 — 이름변경·이동·삭제 불가',shortcutNote:'바로가기/마운트 — 이름변경·이동·삭제 불가',
    menuFile:'파일',menuEdit:'편집',menuTools:'도구',menuHelp:'도움말',mBookmark:'현재 폴더 북마크',
    mOpen:'선택 항목 열기',mHiddenFiles:'숨김 파일',mViewList:'목록 보기',mViewTree:'TreeMap 보기',
    mRescanDisks:'디스크·폴더 재스캔',mHelp:'사용법',mAbout:'OMA-Tree 정보',
    helpText:'OMA-Tree — 빠른 탐색기 + 폴더 용량 TreeMap.\n\n• 왼쪽: 디스크(남은/사용/전체 용량), 장소, 북마크, 폴더 트리.\n• 목록 위 줄: ← → ↑ 홈, 경로 입력 + 이동, 현재 디스크 남은 용량.\n• 폴더 용량은 뒤에서 계산되고, 재스캔(F5)은 캐시를 비우고 디스크를 다시 읽어요.\n• 이동: 드래그앤드롭, 또는 잘라내기(Ctrl+X) + 붙여넣기(Ctrl+V). 이름변경 F2, 삭제=휴지통, Shift+삭제=영구 삭제.\n• TreeMap 보기: 타일 넓이 = 용량, 큰 것부터 앞쪽.\n• 오른쪽 위: 한국어 ON/OFF 토글과 🎨 테마.',
    aboutText:'OMA-Tree v0.13.0 (omatree-v14)\nBuffloBox에서 떼낸 빠른 탐색기 + 폴더 용량 TreeMap.'}
};
let lang = localStorage.getItem('bufflotree-lang') || localStorage.getItem('bufflodisk-lang') || 'en';
const t = () => T[lang];
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/"/g,'&quot;');
function fmt(n){if(n==null)return '—';const u=['B','KB','MB','GB','TB'];let i=0;while(n>=1024&&i<4){n/=1024;i++}return n.toFixed(i?1:0)+' '+u[i]}
function fmtDate(s){if(!s)return '';const d=new Date(s*1000);return d.toLocaleDateString()+' '+d.toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'})}

let cur = '', entries = [], selected = new Set(), lastClicked = null;
let history = [], histIdx = -1;
let clipboard = [];               // cut paths
let bookmarks = JSON.parse(localStorage.getItem('bufflotree-bookmarks') || localStorage.getItem('bufflodisk-bookmarks') || '[]');
const sizeCache = new Map();      // path -> {size, files}
let navGen = 0;                   // stale size results are ignored
let sortKey = 'size', sortAsc = false;   // default: largest folder first
let viewMode = localStorage.getItem('bufflotree-view') === 'treemap' ? 'treemap' : 'list';
const THEMES = ['dark-green','navy','dark-gray','caramel','light-gray','slate'];
const DARK_THEMES = new Set(['dark-green','navy','dark-gray']);
// v8 theme rename migration: dark-red -> dark-gray, sage -> light-gray
const savedTheme = {'dark-red':'dark-gray',sage:'light-gray'}[localStorage.getItem('bufflotree-theme')] || localStorage.getItem('bufflotree-theme');
let theme = THEMES.includes(savedTheme) ? savedTheme : 'caramel';
function applyTheme(name){
  theme = THEMES.includes(name) ? name : 'caramel';
  document.documentElement.dataset.theme = theme;
  localStorage.setItem('bufflotree-theme', theme);
  const sel = $('theme'); if (sel) sel.value = theme;
}
applyTheme(theme);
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
  try{ diskList = await invoke('disks'); }catch{ diskList=[]; }
  renderDisks();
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
    renderRows(); markActiveSide(); expandTreeTo(cur); loadDisks();
    if (calc && $('calcSizes').checked) fillSizes(gen);
  }catch(err){ $('status').textContent = String(err); OMAProgress.error(String(err)); }
}
function entrySize(e){ return e.is_dir ? (sizeCache.get(e.path)?.size ?? null) : (e.size ?? 0); }
function visibleEntries(){
  const showHidden = $('showHidden').checked;
  let list = entries.filter(e => showHidden || !e.name.startsWith('.'));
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
  return list;
}
function updateSortHeaders(){
  const labels = {thName:t().name, thSize:t().size, thPct:'%', thFiles:t().files, thModified:t().modified};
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
}
function setViewMode(mode){
  viewMode = mode;
  localStorage.setItem('bufflotree-view', mode);
  updateViewButtons();
  if (mode==='treemap' && !$('calcSizes').checked){
    // TreeMap needs sizes: turn calculation on instead of showing equal tiles.
    $('calcSizes').checked = true;
    fillSizes(navGen);
  }
  renderRows();
}
function statusLine(list, known, pending){
  $('status').textContent = `${cur} · ${list.length} ${t().items} · ${t().total} ${fmt(known)}` +
    (pending && $('calcSizes').checked ? ` · ${t().calculating}` : '') +
    (viewMode==='treemap' ? ` · ${t().treemapHint}` : '');
}
function bindEntryEl(el, p, isDir){
  el.onclick = ev => selectRow(p, ev);
  el.ondblclick = () => isDir ? navigate(p) : invoke('open_path',{path:p});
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
  const items = list.map(e=>({e, size:entrySize(e)}))
    .sort((a,b)=> (b.size ?? -1) - (a.size ?? -1) || a.e.name.localeCompare(b.e.name));
  const placeholder = Math.max(known * 0.0015, 1);
  let shown = items.slice(0, TREEMAP_MAX_TILES);
  const rest = items.slice(TREEMAP_MAX_TILES);
  const layoutItems = shown.map(it=>({entry:it.e, size:it.size,
    weight: it.size!=null && it.size>0 ? it.size : placeholder}));
  if (rest.length){
    const restSize = rest.reduce((sum,it)=>sum+(it.size||0),0);
    layoutItems.push({entry:null, restCount:rest.length, size:restSize,
      weight: restSize>0 ? restSize : placeholder});
  }
  const tiles = window.OMA-Treemap.layout(layoutItems, 0, 0, W, H);
  box.innerHTML = tiles.map(tile=>{
    const it = tile.item;
    const style = `left:${tile.x}px;top:${tile.y}px;width:${Math.max(tile.w,0)}px;height:${Math.max(tile.h,0)}px`;
    if (!it.entry){
      return `<div class="tile more" style="${style}" title="${esc(t().moreItems(it.restCount))}">
        ${tile.w>70&&tile.h>30?`<div class="tileName">${esc(t().moreItems(it.restCount))}</div>`:''}
        ${tile.w>110&&tile.h>52?`<div class="tileMeta">${fmt(it.size)}</div>`:''}</div>`;
    }
    const e = it.entry, idx = shown.findIndex(x=>x.e===e);
    const pct = known && it.size!=null ? it.size*100/known : 0;
    const font = Math.max(11, Math.min(22, Math.sqrt(tile.w*tile.h)/7));
    const tip = `${e.path}\n${it.size==null?'…':fmt(it.size)}${known&&it.size!=null?` · ${pct.toFixed(1)}%`:''}` +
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
function renderRows(){
  updateSortHeaders(); updateViewButtons();
  const list = visibleEntries();
  const known = list.reduce((sum,e)=> sum + (entrySize(e)||0), 0);
  const pending = list.some(e => e.is_dir && !sizeCache.has(e.path));
  if (viewMode==='treemap'){ renderTreemap(list, known, pending); return; }
  statusLine(list, known, pending);

  if (!list.length){
    $('rows').innerHTML = `<tr class="emptyRow"><td colspan="5"><div class="emptyBox"><div class="emptyIc">📂</div>${t().emptyFolder}</div></td></tr>`;
    return;
  }
  $('rows').innerHTML = list.map(e=>{
    const c = sizeCache.get(e.path);
    const size = e.is_dir ? c?.size : e.size;
    const pct = known && size!=null ? size*100/known : 0;
    return `<tr class="${e.is_dir?'dir':''} ${selected.has(e.path)?'selected':''}" draggable="true"
      data-p="${esc(e.path)}" data-d="${e.is_dir}">
      <td>${e.is_dir?'📁':'📄'} ${esc(e.name)}${e.is_symlink?' 🔗':''}</td>
      <td class="${e.is_dir&&!c?'pending':''}">${e.is_dir&&!c?'…':fmt(size)}</td>
      <td style="width:26%">${size!=null?`<div class="bar" style="width:${Math.max(pct,0.5)}%"></div>${pct.toFixed(1)}%`:''}</td>
      <td>${e.is_dir ? (c?c.files:'…') : 1}</td>
      <td>${fmtDate(e.modified)}</td></tr>`;
  }).join('');
  document.querySelectorAll('#rows tr').forEach(tr=>bindEntryEl(tr, tr.dataset.p, tr.dataset.d==='true'));
}
function selectRow(p, ev){
  const list = visibleEntries().map(e=>e.path);
  if (ev.shiftKey && lastClicked){
    const a = list.indexOf(lastClicked), b = list.indexOf(p);
    selected = new Set(list.slice(Math.min(a,b), Math.max(a,b)+1));
  } else if (ev.ctrlKey || ev.metaKey){
    selected.has(p) ? selected.delete(p) : selected.add(p); lastClicked = p;
  } else { selected = new Set([p]); lastClicked = p; }
  renderRows();
}

/* Folder sizes: a few at a time, in the background, rows fill in.
   Navigating away bumps navGen so stale work stops being applied. */
async function fillSizes(gen, title){
  const queue = visibleEntries().filter(e=>e.is_dir && !sizeCache.has(e.path)).map(e=>e.path);
  if (!queue.length) return;
  const prog = OMAProgress.start(title || t().calculating,
    { total: queue.length, current: cur, background: !title });
  let i = 0, doneCount = 0;
  async function worker(){
    while (i < queue.length && gen === navGen){
      const p = queue[i++];
      try{ const r = await invoke('dir_size',{path:p}); sizeCache.set(p,{size:r.size,files:r.files}); }
      catch{ sizeCache.set(p,{size:0,files:0}); }
      doneCount++; prog.update(doneCount, queue.length, p);
      if (gen === navGen) renderRows();
    }
  }
  await Promise.all([worker(),worker(),worker(),worker()]);
  if (gen === navGen) prog.done(`${queue.length} ${t().items} · ${cur}`);
  else prog.hide();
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
    localStorage.setItem('bufflotree-bookmarks', JSON.stringify(bookmarks)); renderBookmarks();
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
          dirs.filter(d=>showHidden||!d.name.startsWith('.'))
              .forEach(d=>kids.appendChild(treeNode(d.path, d.name)));
        }catch{}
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
const isProtectedPath = p => normPath(p)==='/' || (!!homePath && normPath(p)===normPath(homePath));
function saveBookmarks(){
  localStorage.setItem('bufflotree-bookmarks', JSON.stringify(bookmarks));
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
async function refresh(){ sizeCache.clear(); await navigate(cur, false); renderTree(); loadDisks(); }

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
    sizeCache.clear();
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
  if (!usable.length){ $('status').textContent=t().protectedNote; return; }
  clipboard = usable; updateClipInfo();
  $('status').textContent = t().cutInfo(clipboard.length);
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
    sizeCache.clear();
    await navigate(nextCur, false);
    await renderTree(); await expandTreeTo(cur); loadDisks();
    $('status').textContent = `${t().renamed}: ${dest}`;
    prog.done(dest);
  }
  catch(err){ $('status').textContent=String(err); prog.error(String(err)); }
}
async function deletePaths(paths, permanent){
  const usable = paths.filter(p=>!isProtectedPath(p));
  if (!usable.length){ $('status').textContent=t().protectedNote; return; }
  const label = usable.length===1 ? usable[0] : `${usable.length} ${t().items}`;
  if (!confirm(permanent ? t().confirmPermanent(label) : t().confirmDelete(label))) return;
  const errors=[];
  let nextCur = cur;
  const prog = OMAProgress.start(permanent ? t().deletePermanent : t().del,
    { total: usable.length, current: label });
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
  updateClipInfo(); sizeCache.clear();
  await navigate(nextCur, false);
  await renderTree(); await expandTreeTo(cur); loadDisks();
  $('status').textContent = errors.length ? errors.join(' · ') : t().deleted;
  if (errors.length) prog.error(errors.join('\n'));
  else prog.done(`${usable.length} ${t().items}`);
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
  invoke('open_path',{path:p});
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
    {label:t().openExternal, fn:()=>invoke('open_path',{path:p})},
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
    {label:t().open, fn:()=> isDir ? navigate(p) : invoke('open_path',{path:p})},
  ];
  if (isDir){
    items.push({label:t().openExternal, fn:()=>invoke('open_path',{path:p})});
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
let treemapResizeTimer = null;
new ResizeObserver(()=>{
  if (viewMode!=='treemap') return;
  clearTimeout(treemapResizeTimer);
  treemapResizeTimer = setTimeout(()=>renderRows(), 80);
}).observe($('treemapWrap'));
$('calcSizes').onchange = ()=>{ syncMenuChecks(); renderRows(); if($('calcSizes').checked) fillSizes(navGen); };
$('showHidden').onchange = ()=>{ syncMenuChecks(); renderRows(); renderTree(); };
$('disksRefresh').onclick = rescan;
$('langToggle').onclick = ()=>{
  lang = lang==='ko' ? 'en' : 'ko';   // 한국어 ON = ko, OFF = English
  localStorage.setItem('bufflotree-lang', lang);
  applyLang(); renderRows();
};
$('theme').onchange = ()=>{ applyTheme($('theme').value); renderRows(); };
[['thName','name'],['thSize','size'],['thPct','size'],['thFiles','files'],['thModified','modified']].forEach(([id,key])=>{
  $(id).onclick = ()=>{
    if (sortKey===key && id!=='thPct') sortAsc=!sortAsc;
    else { sortKey=key; sortAsc = key==='name'; }   // size/files/date: largest/newest first
    renderRows();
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
    case 'open': invoke('open_path',{path: sel || cur}); break;
    case 'openExternal': invoke('open_path',{path: cur}); break;
    case 'rescan': rescan(); break;
    case 'cut': $('cutBtn').click(); break;
    case 'paste': pasteInto(cur); break;
    case 'rename': $('renameBtn').click(); break;
    case 'copyPath': copyPath(sel || cur); break;
    case 'delete': deleteSelected(false); break;
    case 'deletePermanent': deleteSelected(true); break;
    case 'calcSizes': { const cb=$('calcSizes'); cb.checked=!cb.checked; cb.onchange(); break; }
    case 'showHidden': { const cb=$('showHidden'); cb.checked=!cb.checked; cb.onchange(); break; }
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

/* Startup: places + tree roots + home listing only. No scan. */
applyLang();
loadDisks();
renderPlaces();
renderTree();
invoke('home_path').then(p=>{ homePath=p; navigate(p); });

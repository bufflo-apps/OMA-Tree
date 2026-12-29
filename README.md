# OMA-Tree v23 (0.23.0)

> v23 (0.23.0): full-audit safety fixes, no UI/feature changes
> beyond safety prompts. Moving a folder into itself through a
> symlinked destination is blocked (canonical check; rename errors
> other than EXDEV are reported instead of falling back to a
> recursive copy). Cross-filesystem move/trash preserves mode
> (never widened), timestamps, hard links, symlinks and FIFOs,
> recreates device nodes, refuses sockets, keeps sparse files
> sparse, and removes the partial copy while keeping the source on
> failure; recursive copy/delete never crosses a mount point found
> inside the tree. Protected paths (/etc, /usr, ~/.ssh and other
> credential stores, ...) cannot be renamed/moved/deleted and are
> excluded from cleanup candidates with the excluded count shown;
> delete confirmations list the actual paths. Duplicate selection
> always keeps at least one copy per group. Trash follows the
> freedesktop specification (percent-encoded Path, local
> DeletionDate, O_EXCL info file, per-mount .Trash-$uid on other
> filesystems) so file managers can restore. Synchronous commands
> moved to blocking threads (no UI freeze) and external tools
> (smartctl/curl/PDF) have both pipes drained while running, so
> large output cannot deadlock into a timeout. Broken saved
> settings or a broken settings backup no longer blank the window:
> values are validated, valid ones kept, broken ones reported and
> left untouched; a corrupt size-cache file is moved aside instead
> of being overwritten with defaults. Packaging: Flatpak manifest
> updated (GNOME 48, network/portal permissions, metainfo,
> icons), deb/rpm dependencies declared (webkit/gtk/glib/xdg-utils,
> smartmontools+curl recommended). Build v23 only; v22 and below
> are superseded.
>

> v22 (0.22.0): deep-test bug fixes, no UI/feature changes. Snapshot
> through a relative/symlinked root no longer records ancestors up to
> "/" or a bogus 0-byte root, snapshot file counts match the folder
> scan (symlinks are not files), and folders holding only a fifo, a
> hard-link duplicate or a skipped mount stay in snapshots. A symlink
> whose target sits behind an unreadable folder is no longer reported
> as broken (cleanup candidate); largest/oldest rows show the symlink
> marker again. Folder-size completion fires exactly once, scan
> cancellation is checked per folder, stacked mounts report the
> topmost filesystem, and a mount point containing a backslash before
> a multi-byte character no longer panics. Exports never overwrite or
> write through a broken symlink (export/rename/move/trash/settings/
> log/PDF), two snapshots saved in the same second no longer overwrite
> each other, CSV export carries a UTF-8 BOM and a header row even
> when empty, and the built-in PDF writer no longer prints the report
> CSS or cuts long lines off. Verified with a 60,003-file tree
> (exact byte/file totals), symlink/hard-link/unreadable (as nobody)/
> root-mount scans and HTML/PDF/CSV/JSON export tests.
> (v22 superseded by v23.)
>
> v21 (0.21.0): report export HTML (styled) / PDF (chromium,
> wkhtmltopdf or weasyprint if installed, built-in PDF writer as
> fallback), SMART disk health badge + Tools menu (smartctl from
> smartmontools; install hint when missing), update check with a
> user-set URL (manual or at startup, never auto-installs), error
> log with masked home paths exported only after consent, settings
> backup/restore (~/Downloads/omatree-settings*.json), and
> packaging for deb/rpm/AppImage plus a Flatpak manifest
> (packaging/build-packages.sh). The v18 scan rules are unchanged.
> (v21 superseded by v22.)
>
> v20 (0.20.0): capacity reconciliation at a mount root. The list
> total (e.g. 426.8 GB at /) never matched disk used (754.3 GB)
> because skipped mounts, unreadable folders, reserved blocks,
> deleted-but-open files and FS metadata are used space the scan
> does not count. Now the gap is shown as explicit rows (reserved
> space from statvfs f_bfree-f_bavail, plus the remaining
> difference) so known + difference = used, the status line shows
> that equation, and every % in list/TreeMap is based on disk used
> at a mount root instead of the known subtotal.
> Build v20 only; v19 and below do not build.
>
> v19 (0.19.0): compile fix only — E0382 partial move in the
> largest-files / oldest-files result mapping (is_symlink is now
> evaluated before f.path is moved). All v18 features kept.
> (v19 superseded by v20.)
>

> v18 (0.18.0): scan boundaries + speed. Virtual filesystems (/proc,
> /sys, cgroup, devpts, ...) are never entered. A scan never crosses
> into another mount found below the root — other disks, NFS, tmpfs,
> snap/squashfs and bind mounts are skipped without reading inside
> them; open that mount itself and it is calculated normally.
> Symlinks are never followed (link size only, target counted once),
> hard links are counted once by (dev, ino), and unreadable folders
> plus skipped mounts are shown with every result (folder rows get a
> warning marker; analysis and snapshots list them). Bug fixes:
> oldest-files progress no longer stuck at 0, symlink file size no
> longer blank, snapshot/analysis results include unreadable and
> skipped folders. Speed: other filesystems are not read at all,
> cleanup is one parallel pass (was two walks), snapshot aggregation
> is batched, metadata comes from the directory entry without a path
> re-lookup, workers = cores x 2 capped at 16.
> (v18 superseded by v19: did not compile.)
>
> v17 (0.17.0): QDirStat/TreeSize-style tools — file-type statistics,
> oldest files + age buckets, cleanup candidates with select-all/trash,
> scan snapshots saved to ~/.local/share/oma-tree/snapshots and
> compared with a fresh scan.

> v16 (0.16.0): speed + features. Folder sizes are one parallel batch
> scan (worker pool across folders, huge folders split across workers,
> bounded queue) with a disk cache in ~/.cache/oma-tree — cached sizes
> show instantly on navigation, then fresh results replace them folder
> by folder. New toolbar tools: Largest files (top N with min size,
> bounded heap), Duplicate files (size → head/tail sample → full
> SHA-256, parallel hashing, wasted-space total, select extras and
> trash them), Export of the current list or analysis results as
> CSV/JSON/HTML into ~/Downloads (never overwrites). Name filter above
> the list. Metadata for huge folders is read in parallel chunks.
> Build v16 only; v15 and below are superseded.

> v15 (0.15.0): memory + TreeMap fix. TreeMap was broken by a syntax error
> (`global.OMA-Treemap` is not a valid assignment, so treemap.js never
> loaded and the view threw). Memory: the list is now virtualized (only
> viewport rows become DOM nodes — 100,000 items render ~51 rows), the
> folder-size cache is LRU-capped at 2,000, stale folder-size scans are
> cancelled on navigation instead of piling up, the Rust scan is
> iterative with O(depth) memory (no HashSet of every directory), the
> TreeMap picks its top 300 tiles in one pass without sorting/copying
> every entry, and the folder tree caps rendered children at 1,000.
> Build v15 only; v14 and below are superseded.


v13 (0.13.0): Common progress status window: job name, current item, % + bar, done/total count and elapsed time while working; completion notice with Close button, error notice on failure. Unknown totals show an animated indeterminate bar (no fake %).
Folder-size calculation shows a real folder-count %, rescan/move/delete/
create/rename show count + current item, and completion/error notices stay
until closed (completion auto-hides after 8s). Background size calculation
never overwrites a completion/error notice. Screen, menus and features are
unchanged from v12. Bottom `bufflotree-v13 · v0.13.0`.
Build v13 only; v12 and below are superseded.


Fast file explorer + folder-size TreeMap, split from BuffloBox.
Renamed from BuffloDisk in v6; the app identifier is kept so old bookmarks/language settings carry over.

v12 (0.12.0): layout only, no feature changes. The top is now a menubar
like the other Bufflo apps — File / Edit / Tools / Help first (program name
stays in the title bar only), with the Folder sizes / Hidden checkboxes,
the Korean on/off toggle (ON = Korean, OFF = English, remembered) and the
🎨 theme on the right. Home, the ← → ↑ direction buttons and the path
input moved down to the current-disk free-space row above the list
(← → ↑ Home, path + Go, then 💽 mount, free-space bar and numbers).
Menu items run the same actions as the toolbar (new folder, bookmark,
open, rescan, cut/paste/rename/copy path/delete, folder-size and hidden
toggles, list/TreeMap view, help/about). BuffloZip v25 size, 6 themes
with Cafe Caramel default, bottom `bufflotree-v12 · v0.12.0`.
Build v12 only; v11 and below are superseded.

v11 (0.11.0): back to the BuffloZip v25 size — no feature changes. The
enlarged common size (14.5px text, 29px icons, 64x60px toolbar buttons) is
reverted to 13px text, 20px icons and compact padding; only the fast hover
tooltips (English/Korean) are kept, and the program name in front of the
menu is removed (window title and bottom-right `bufflotree-v11 · v0.11.0`
stay). The 6 common themes with Cafe Caramel default are unchanged.
Build v11 only; v10 and below are superseded.

v10 (0.10.0): unified Bufflo screen (same layout rules as every Bufflo app) —
no feature changes. Top bar: 🌳 logo left, path in the middle, language + 🎨
theme right. Below it a big-icon toolbar (buttons at least 64×60px, 29px icons,
small name labels, fast hover tooltips that follow the language; only Rescan
uses the accent color). Left folder-tree sidebar + center file list with taller
rows, bold names and the size bars kept; an empty folder now shows a big 📂
guide. Bottom status bar: status message left, `bufflotree-v10 · v0.10.0`
bottom-right. Cafe Caramel stays the default of the 6 common themes, body text
14.5px. Build v10 only; v9 and below are superseded.

v9 (0.9.0): dedicated OMA-Tree icon only — no feature changes. The old
cream/navy/gold frame shared with other Bufflo apps is replaced by a deep
green tile with a folder tree (amber root folder branching to sky and coral
subfolders, white size bars), so it stands apart in the app menu, taskbar and
file manager. All bundled sizes (32/128/256) and the .desktop/AppImage icon
use the new artwork. Build v9 only; v8 and below are superseded.

v8 (0.8.0): themes revised — Dark Red replaced by Dark Gray, Sage by
Light Gray (saved choices migrate automatically). Toolbar buttons from
Rescan to TreeMap now use the BuffloZip style: icon on top, name below.

v7 (0.7.0): theme picker (🎨, top-right next to the language selector,
remembered). Six Bufflo common themes — dark 3 from BuffloMP3 (Dark Green,
Navy, Dark Red) and calm 3 (Cafe Caramel = existing, Sage, Slate Blue) —
applied through CSS variables so the same palette can be reused in every
Bufflo app (`themes/bufflo-themes.css` + `themes/THEMES.md`). TreeMap tiles
darken on dark themes. New icon in BuffloZip style (cream, navy border, gold).

v6 (0.6.0): renamed BuffloDisk → OMA-Tree. The list now sorts by folder
size, largest first, by default (click a header to change; ▲/▼ shows the
current sort, and not-yet-calculated folders sink to the bottom). The sort
header row stays pinned at the top while scrolling. Mouse back/forward side
buttons navigate history (Alt+←/→ too). New TreeMap view (▦ TreeMap button
in the toolbar, remembered): tile area is proportional to size with the
largest tile first at the top-left; folders are warm-colored, files
green-grey. Click selects, double-click opens, right-click menu and
drag-and-drop work on tiles too. Beyond 300 tiles the rest is one "+N more"
tile — List view shows everything. Switching to TreeMap turns folder-size
calculation on if it was off. Also added the missing install-appimage.sh,
so `./build-appimage.sh --install-deps --install` works end to end.

v5 adds right-click menus everywhere on the left: folder tree, Places,
bookmarks, and disks. Open, open in the system file manager, expand/collapse
(tree), add/remove bookmark, new folder inside, paste here, cut (move),
rename, copy path, delete to Trash, or delete permanently. Tree and bookmark
folders can also be dragged onto another folder to move them. Places and disk
mounts are shortcuts, so rename/move/delete are disabled there; "/" and the
home folder itself are protected everywhere. Right-clicking empty left-pane
space acts on the current folder.

v4 adds a Rescan button (⟳ Rescan in the toolbar, or F5 / Ctrl+R): it clears
the folder-size cache, re-lists the current folder, re-reads every disk's
total/used/free, rebuilds the tree and recalculates visible folder sizes.
The ⟳ next to "Disks" does the same full rescan.

v3 shows each disk's total / used / free space with percentages and a bar
(left sidebar "Disks" + a strip for the current folder's disk; green <75%
used, orange <90%, red above). Click a disk to open it; ⟳ refreshes.

v2 fixes the 40-second startup: v1 recursively scanned the whole home folder
before showing anything. v2 lists only the current folder instantly and
calculates each visible folder's size in the background (4 at a time, cached),
filling rows in as results arrive. Turn off "Folder sizes" for a pure explorer.

- Left: Places, folder bookmarks (★, saved), lazy folder tree (expands on click)
- Right: details — name, size with share bar, file count, modified date; sortable
- New folder, rename (F2), delete to Trash (Shift+Delete = permanent)
- Move: drag & drop onto folders/tree/bookmarks, or Cut (Ctrl+X) + Paste (Ctrl+V);
  dropping files from another app moves them into the current folder
- Multi-select with Ctrl/Shift click, right-click menu, back/forward/up/home
- Hidden files toggle; symlinks are not followed for size calculation

English by default; turn Korean on with the top-right 한국어 ON/OFF toggle.

## Build (Ubuntu / Arch Linux)

```bash
./build-appimage.sh --install-deps --install
# quick test:
cd src-tauri && env -u LD_LIBRARY_PATH -u WEBKIT_EXEC_PATH cargo run
```

---

# OMA-Tree (한국어)

BuffloBox에서 떼낸 빠른 탐색기 + 폴더 용량 TreeMap 프로그램입니다.
v6에서 BuffloDisk에서 이름이 바뀌었고, 앱 식별자는 그대로 둬서 기존 북마크·언어 설정을 이어받습니다.

v12 (0.12.0): 화면 배치만 변경, 기능 변경 없음. 상단은 다른 Bufflo 프로그램처럼
파일·편집·도구·도움말 메뉴가 맨 앞에 오고(프로그램 이름은 타이틀바에만),
오른쪽에 폴더 용량·숨김 체크, 한국어 온/오프 토글(ON=한국어, OFF=영어, 기억됨),
🎨 테마가 있습니다. 홈·방향키(← → ↑)·경로 입력은 아래 현재 디스크 남은 용량
줄로 내려갔습니다(← → ↑ 홈, 경로 입력+이동, 그다음 💽 마운트·남은 용량 막대와
숫자). 메뉴 항목은 도구모음과 같은 동작입니다(새 폴더·북마크·열기·재스캔·
잘라내기/붙여넣기/이름변경/경로 복사/삭제·폴더 용량/숨김 토글·목록/TreeMap
보기·사용법/정보). BuffloZip v25 사이즈, 테마 6종·카페 카라멜 기본, 하단
`bufflotree-v12 · v0.12.0`. 빌드는 v12만 하세요. v11 이하는 구버전입니다.

v11 (0.11.0): BuffloZip v25 규격으로 되돌림 — 기능 변경 없음. 공통 규격으로
키웠던 크기(본문 14.5px·아이콘 29px·도구모음 버튼 최소 64×60px)를 본문
13px·아이콘 20px·촘촘한 여백으로 되돌리고, 빠른 마우스오버 툴팁(영어/한국어)만
유지했습니다. 메뉴 앞 프로그램 이름은 뺐고 창 제목과 하단 오른쪽
`bufflotree-v11 · v0.11.0` 표시는 그대로입니다. 공통 테마 6종·카페 카라멜
기본은 그대로입니다. 빌드는 v11만 하세요. v10 이하는 구버전입니다.

v10 (0.10.0): 전체 Bufflo 프로그램 공통 화면 규격으로 통일 — 기능 변경 없음.
상단 바는 왼쪽 🌳 로고, 가운데 경로, 오른쪽 언어 + 🎨 테마. 그 아래 큰 아이콘
도구모음(버튼 최소 64×60px, 아이콘 29px, 아래 작은 이름표, 언어 따라가는 빠른
마우스오버 툴팁, 강조색은 재스캔 하나만). 왼쪽 폴더 트리 사이드바 + 가운데 파일
리스트(행 높이 넉넉, 이름 굵게, 용량 막대 유지), 빈 폴더는 큰 📂 안내 표시.
하단 상태바 왼쪽 상태 메시지, 오른쪽 아래 `bufflotree-v10 · v0.10.0`. 테마는
공통 6종 중 카페 카라멜 기본 유지, 본문 글자 14.5px. 빌드는 v10만 하세요.
v9 이하는 구버전입니다.

v9 (0.9.0): OMA-Tree 전용 아이콘만 교체 — 기능 변경 없음. 다른 Bufflo
앱과 공유하던 크림/곤색/금색 틀을 버리고, 짙은 초록 바탕에 폴더 트리
(호박색 루트 폴더에서 하늘색·코랄색 하위 폴더로 가지가 뻗고 흰 용량 막대
표시)로 바꿔 앱 메뉴·작업표시줄·파일관리자에서 확실히 구별됩니다. 번들
아이콘 32/128/256 전부와 .desktop/AppImage 아이콘에 새 그림을 적용했습니다.
빌드는 v9만 하세요. v8 이하는 구버전입니다.

v8 (0.8.0): 테마 교체 — 다크레드 대신 다크그레이, 세이지 대신 연한그레이
(저장된 선택은 자동으로 이어받습니다). 재스캔부터 TreeMap까지 도구줄 버튼을
BuffloZip처럼 아이콘이 위, 이름이 아래에 오는 방식으로 바꿨습니다.

v7 (0.7.0): 테마 선택(🎨, 상단 오른쪽 언어 선택 옆, 선택 기억).
Bufflo 공통 테마 6종 — 어두운 3개(다크그린·곤색·다크레드, BuffloMP3 색상)와
차분한 3개(카페 카라멜=기존·세이지·슬레이트 블루)를 CSS 변수로 적용해서
다른 Bufflo 앱에도 같은 색상을 쓸 수 있습니다(`themes/` 폴더 참고).
어두운 테마에서는 TreeMap 타일도 어두워집니다. 아이콘은 BuffloZip 스타일
(크림 배경, 곤색 테두리, 금색)로 새로 만들었습니다.

v6 (0.6.0): BuffloDisk → OMA-Tree로 이름 변경. 기본 정렬이 폴더 크기
큰 순으로 바뀌었습니다(헤더를 눌러 변경, ▲/▼로 현재 정렬 표시, 아직
계산 안 된 폴더는 맨 아래). 스크롤해도 상단 정렬 헤더가 계속 보입니다.
마우스 뒤로/앞으로 버튼으로 이동 기록을 오갈 수 있습니다(Alt+←/→도 가능).
TreeMap 보기가 생겼습니다(도구줄 ▦ TreeMap 버튼, 선택 기억). 타일 넓이가
용량에 비례하고 가장 큰 타일이 왼쪽 위 앞쪽에 옵니다. 폴더는 따뜻한 색,
파일은 초록-회색입니다. 클릭 선택, 더블클릭 열기, 우클릭 메뉴,
드래그앤드롭이 타일에서도 됩니다. 300개를 넘으면 나머지는 "+N개 더"
타일 하나로 묶이고, 전체는 목록 보기에서 봅니다. TreeMap으로 바꾸면
폴더 용량 계산이 꺼져 있어도 자동으로 켜집니다. 빠져 있던
install-appimage.sh도 넣어서 `./build-appimage.sh --install-deps --install`이
끝까지 됩니다.

v5는 왼쪽 전체에 우클릭 메뉴를 추가했습니다. 폴더 트리, 장소, 북마크,
디스크에서 우클릭하면 열기, 시스템 탐색기로 열기, 펼치기/접기(트리),
북마크 추가/삭제, 안에 새 폴더, 여기에 붙여넣기, 잘라내기(이동),
이름변경, 경로 복사, 휴지통 삭제, 영구 삭제를 할 수 있습니다.
트리와 북마크 폴더는 다른 폴더로 끌어다 놓아 이동할 수도 있습니다.
장소와 디스크 마운트는 바로가기라 이름변경·이동·삭제가 꺼져 있고,
"/"와 홈 폴더 자체는 어디서든 보호됩니다. 왼쪽 빈 곳 우클릭은 현재 폴더 기준입니다.

v4는 재스캔 버튼(도구줄 ⟳ 재스캔, 또는 F5 / Ctrl+R)을 추가했습니다.
폴더 용량 캐시를 비우고, 현재 폴더를 다시 읽고, 디스크별 전체/사용/남은
용량을 다시 읽고, 트리를 다시 만들고, 보이는 폴더 용량을 처음부터 다시 계산합니다.
"디스크" 옆 ⟳도 같은 전체 재스캔입니다.

v3는 디스크별 전체/사용/남은 용량과 비율 %, 막대를 보여줍니다
(왼쪽 "디스크" 목록 + 현재 폴더 디스크 줄, 사용 75% 미만 초록·90% 미만 주황·그 이상 빨강).
디스크를 누르면 그 위치로 이동하고, ⟳로 새로고침합니다.

v2는 40초 로딩을 고쳤습니다. v1은 시작하자마자 홈 전체를 재귀 스캔한 뒤에야
화면이 나왔습니다. v2는 현재 폴더만 즉시 보여주고, 보이는 폴더 용량은
백그라운드에서 4개씩 계산해 행에 채워 넣습니다(캐시됨).
"폴더 용량"을 끄면 순수 탐색기로만 동작합니다.

- 왼쪽: 장소, 폴더 북마크(★, 저장됨), 눌러서 펼치는 지연 로딩 폴더 트리
- 오른쪽: 세부 내용 — 이름, 비율 막대 포함 크기, 파일 수, 수정일, 정렬 가능
- 새 폴더, 이름변경(F2), 휴지통 삭제(Shift+Delete = 영구 삭제)
- 이동: 폴더·트리·북마크에 드래그앤드롭, 또는 잘라내기(Ctrl+X)+붙여넣기(Ctrl+V),
  다른 앱에서 파일을 끌어다 놓으면 현재 폴더로 이동
- Ctrl/Shift 클릭 다중 선택, 우클릭 메뉴, 뒤로/앞으로/위로/홈
- 숨김 파일 토글, 용량 계산 시 심볼릭 링크는 따라가지 않음

기본 언어는 영어이고, 오른쪽 위 한국어 ON/OFF 토글로 한국어를 켤 수 있습니다.

# Harness Desktop

macOS 桌面工具，整合 Harness 設定管理與 AI SDLC Hub。可查看版本、編輯設定、預覽並發布到本機 CLI，也可閱讀 Markdown 工程紀錄，透過 Git 自動保存版本。

## 開啟桌面版

本機需已部署 Harness，並安裝 Python 3.11 以上與 Git。從原始碼打包另需 Rust 工具鏈與 macOS 開發工具。

```bash
./scripts/package_app.sh
open "dist/Harness Desktop.app"
```

開發時可直接執行 `cargo run --locked`。關閉視窗後可由選單列重新顯示，⌘Q 結束程式。

## 操作流程

1. 開啟「Harness 設定」的「部署概覽」，查看管理工具與四個 CLI 的指令、技能版本。括號內是內容快照的短雜湊，同一個發行版號可以有多份快照。
2. 按「選擇設定資料夾…」開啟可編輯的 Harness Git 工作目錄。第一次會嘗試 `~/Documents/code/ai_coding_labs`，之後記住上次選取的來源。
3. 在「指令與技能」調整角色指令清單，或編輯清單中的 `.md`、`.mdc`、`.txt` 文件。使用 `skill_routing: "metadata"` 的來源可在技能表單勾選適用角色。舊版來源依 `profiles/harness.json` 決定發布對象，仍可編輯技能原文。「儲存設定檔」與 ⌘S 只寫入來源檔案。
4. 在「發布變更」選擇指令、技能或完整配置，按「預覽變更」查看受影響的 CLI 與路徑。確認後按「確認套用」。若來源或部署目標已變更，請重新預覽。套用後會顯示驗證結果與交易收據。既有 CLI 工作階段要重新開啟，才會載入新配置。
5. 在「版本管理」的「發布紀錄與還原」選擇收據類型，可用上次收據、選擇收據檔或貼上較早的收據路徑回退指令或技能。現行管理工具只支援回退最新一筆完整配置；桌面版的指定收據回退適用於指令與技能。

部署沿用已安裝的 `harness.py` 與預覽 hash。若來源版號已使用，桌面版會先提交新版本標籤，重新產生預覽，等你再次確認才發布。App 的來源偏好與收據獨立保存，選擇來源不會啟動 Note Sync 的備份或推送。

儲存時若其他程式仍開著舊檔，桌面版會顯示保留舊檔的 `.bak` 路徑。請等另一個程式完成寫入並關閉檔案後再比較兩份內容。這份備份會留在本機，Harness 發布時會略過它。

在「版本管理」展開「舊版本與空間清理」，選擇額外保留最近 0、1、3 或 5 個版本，預設 3 個。查詢後會列出保留與可清理項目。修改保留數量後須重新查詢。若管理工具無法確認引用，清理會停用。刪除後，依賴這些版本的舊收據可能無法還原。

## SDLC Hub

1. 啟動後會直接顯示「筆記」，頂部工具列可切換「筆記」（⌘1）、「備份」（⌘2）與「Harness 設定」。沿用 Note Sync 已設定的資料夾。首次使用可按「加入 AI SDLC Hub 備份」，加入 `SDLC_HUB_PATH` 指定的目錄，預設位置是 `~/Documents/code/ai-sdlc-hub`。其他位置可從「＋ 加入資料夾」選取。
2. 從「筆記」左側清單選擇 Markdown 文件即可於右側閱讀排版預覽。用「編輯」修改內容，或用「歷史」查看該檔已提交的版本。切往「備份」或「Harness 設定」時會先儲存編輯內容，返回「筆記」會回到原本開啟的文件；遇到外部修改時，會留在筆記頁讓你處理。
3. 切到「備份」可在主內容區查看狀態、暫停自動備份、立即提交或管理備份資料夾。預設每五分鐘檢查一次，切到其他頁面仍會執行。Git 自動推送預設關閉，可沿用現有設定或在這裡開啟。
4. 若舊版 Note Sync 已在執行，「顯示 Note Sync」可回到原視窗。結束獨立版後，Harness Desktop 會自動接手。兩個新版入口共用同一把備份鎖。若之前是從終端機直接執行舊版 `note_sync`，請先結束該程序再開新版。

### 筆記與備份操作

macOS 儲存筆記時會保留檔案屬性。若其他程式仍開著原檔，請記下畫面上的復原路徑，待對方關閉後再比對內容。自動加入 Git 的檔案會排除這些隱藏的復原檔。

- **加入資料夾**會先預覽範圍，確認前不會在選取的資料夾建立 Git 儲存庫。既有設定與 AI SDLC Hub 預設沿用整庫備份。新的一般資料夾預設只備份 Markdown、PNG、JPEG、GIF、WebP、SVG、PDF，略過隱藏路徑、target 和 node_modules。若使用舊版程式，它可能不認得新範圍，請避免用舊版開啟同一設定。
- **遠端推送**仍預設關閉。啟用後推送目前分支所有尚未上傳的提交，包含其他檔案的歷史。備份範圍只限制本程式這次加入提交的檔案。中途關閉推送會略過後續資料夾。推送失敗時可在該資料夾按「重新推送」，不會順便提交新文件。
- **筆記**可用 ⌘N 在已加入的根目錄新增檔案。釘選後可從側欄快速開啟。選「並排」可同步編輯與預覽，空間不足時先顯示編輯器。「歷史」從背景載入版本，可與目前內容比較。檔案狀態會區分 Git 忽略、尚未追蹤和與本機版本一致。
- **搜尋**每個資料夾最多列出 5,000 則筆記。預設索引每檔前 256 KiB，有截斷提示時可擴大至每檔 16 MiB，每輪內容上限 128 MiB。搜尋摘要使用小寫索引文字。
- **儲存衝突**可先比較差異，再決定是否捨棄編輯，或保留自己的副本。原檔已移動或刪除時，⌘S 不會直接重建。要在原位置重建，請按「重新建立原檔…」並確認。
- **AI 分析**會先詢問同意。診斷內容包括路徑、檔名、Git 狀態、遠端、提交訊息與錯誤，會由已登入的 AI CLI 傳到其雲端服務。資料夾、錯誤原因或備份批次改變後，舊結果會失效。

## Note Sync 獨立版

Lightweight macOS menu-bar tool for Markdown note folders:

- Closing the window (red button) keeps the app running in the menu bar and backing up; 「顯示視窗」 in the menu bar icon or the Dock icon brings it back. ⌘Q or 「結束」 quits
- Watch multiple folders and periodically `git add` + `git commit` (`update N files`)
- Optional auto push, off by default: 「備份」 tab → 「自動推送」. After each backup the current branch is pushed to the upstream it already has (for example `origin/main` on GitHub), whenever it is ahead, so a push that failed is tried again next time. It never forces, pulls, adds a remote or sets an upstream, and sends no tags, submodules or other branches; a folder without an upstream on a remote is only backed up locally. Turning it off also stops the folders not yet pushed in the current run. When the remote has newer commits the push is refused and the status line asks for a `git pull`. The app has no terminal, so Git credentials must already work without a prompt (macOS keychain or an SSH agent); a push is stopped after 120 s
- `git init` when a folder is not a repo. A folder inside another repo (not its top level) is skipped with a warning, so files outside the folder are never committed
- Top switcher: 「筆記」 (⌘1) shows the note list on the left and the open document on the right; 「備份」 (⌘2) opens the full-width backup workspace, and returning to 「筆記」 restores the open note. In 「筆記」, 「最近更新」 shows the newest 30 Markdown notes across watched folders, ordered by the later of creation and modification time, without duplicate paths. This section starts expanded; folder sections start collapsed. Hover a note for its full path; right-click a note to copy its path or reveal it in Finder. Each folder still lists its Markdown notes, newest modified first. Click a folder title to fold or unfold it; searching shows matches in every folder and hides the recent section to avoid duplicate results. The search box filters by name, folder and text as you type; ⌘F jumps to it from either view. 「＋ 加入資料夾」 is at the end of the list
- Optional: with [`qmd`](https://github.com/tobi/qmd) on PATH, matching notes from other qmd collections appear under 「其他地方」
- Right: one note open for editing. It saves on its own about 1 s after you stop typing, and before switching notes, closing or quitting; ⌘S saves at once. 「編輯｜預覽｜並排｜歷史」 switches between the editor, rendered Markdown (⌘E toggles these two) and the note's backed-up versions. 「歷史」 is read only: pick a version to view it, copy its text, or save it as a new note next to the original; the open note is never changed. Autosave never overwrites a note changed elsewhere and never recreates one moved or deleted elsewhere; it stops and offers the newer version, and waits while an input method is still composing. Unsaved edits pause auto-commit
- The line below the search box tells whether everything is backed up; click it to open the 「備份」 tab. Its time is when the newest version was made (hover for the last check), and 「已存檔，等下次備份」 means a save is not in a version yet; with auto push on it reads 「已備份並推送」 once every folder has reached its remote, and a failed push shows as a warning while the local version is kept. The 「備份」 tab shows the same state with its full explanation, and holds the 「自動備份」 and 「自動推送」 switches, 「立即備份」, and the watched folders with add and remove

### Note Sync requirements

- Rust toolchain
- `git` on PATH
- `qmd` on PATH (optional; the built-in note list search works without it)

### Run Note Sync

```bash
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"
cargo run --locked --release --bin note_sync
```

### macOS `.app`

```bash
./scripts/package_app.sh --notes
open "dist/Note Sync.app"
```

打包會用 `assets/icon/`（Codex 設計）產生 `.icns`，輸出到 `dist/Note Sync.app`，並可複製到 `~/Applications`。

Config: `~/Library/Application Support/app.NoteSync.note-sync/config.json`（via `directories` crate）。

## Tests

```bash
cargo test
```

## SDLC

工程紀錄位於 `ai-sdlc-hub` 的 `auto-git` 專案。桌面管理器首版為 `AISDLC-2026-1201-harness-desktop`，Note Sync 首版為 `AISDLC-2026-1109-note-sync-mvp`。

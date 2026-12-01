# Harness Desktop

macOS 桌面工具，可查看本機 Harness 版本、編輯來源設定、預覽及發布到本機 CLI。既有 Note Sync 筆記工具保留獨立入口。

## 開啟桌面版

本機需已部署 Harness，並安裝 Python 3.11 以上與 Git。從原始碼打包另需 Rust 工具鏈與 macOS 開發工具。

```bash
./scripts/package_app.sh
open "dist/Harness Desktop.app"
```

開發時可直接執行 `cargo run --locked`。關閉視窗後可由選單列重新顯示，⌘Q 結束程式。

## 操作流程

1. 在「部署總覽」查看管理工具與四個 CLI 的指令、技能版本。括號內是內容快照的短雜湊，同一個發行版號可以有多份快照。
2. 在「設定來源目錄」選擇可編輯的 Harness Git 工作目錄。第一次會嘗試 `~/Documents/code/ai_coding_labs`，之後記住上次選取的來源。
3. 在「設定編輯」選擇檔案。可調整各角色採用的指令檔清單、編輯共用或角色指令，以及設定技能適用角色或編輯技能本文。「儲存到來源」與 ⌘S 只寫入來源檔案。
4. 在「本機發布」選擇指令、技能或完整配置，按「預覽變更」查看受影響的 CLI 與路徑。確認後按「發布此預覽」。若來源或部署目標已變更，請重新預覽。套用後會顯示驗證結果與交易收據。既有 CLI 工作階段要重新開啟，才會載入新配置。
5. 在「交易收據與回退」選擇交易類型，可用上次收據或貼上較早的收據路徑回退指令或技能。現行管理工具只支援回退最新一筆完整配置；桌面版的指定收據回退適用於指令與技能。

部署沿用已安裝的 `harness.py` 與預覽 hash。桌面版保留來源的版本標籤，發布本身不遞增版號、不建立 Git commit。App 的來源偏好與收據獨立保存，選擇來源不會啟動 Note Sync 的備份或推送。

## Note Sync

Lightweight macOS menu-bar tool for Markdown note folders:

- Closing the window (red button) keeps the app running in the menu bar and backing up; 「顯示視窗」 in the menu bar icon or the Dock icon brings it back. ⌘Q or 「結束」 quits
- Watch multiple folders and periodically `git add` + `git commit` (`update N files`)
- Optional auto push, off by default: 「備份」 tab → 「自動推送」. After each backup the current branch is pushed to the upstream it already has (for example `origin/main` on GitHub), whenever it is ahead, so a push that failed is tried again next time. It never forces, pulls, adds a remote or sets an upstream, and sends no tags, submodules or other branches; a folder without an upstream on a remote is only backed up locally. Turning it off also stops the folders not yet pushed in the current run. When the remote has newer commits the push is refused and the status line asks for a `git pull`. The app has no terminal, so Git credentials must already work without a prompt (macOS keychain or an SSH agent); a push is stopped after 120 s
- `git init` when a folder is not a repo. A folder inside another repo (not its top level) is skipped with a warning, so files outside the folder are never committed
- Left: a sidebar with two tabs at its bottom, 「筆記」 (⌘1) and 「備份」 (⌘2); the open note stays on the right in both. In 「筆記」, 「最近更新」 shows the newest 30 Markdown notes across watched folders, ordered by the later of creation and modification time, without duplicate paths. This section starts expanded; folder sections start collapsed. Hover a note for its full path; right-click a note to copy its path or reveal it in Finder. Each folder still lists its Markdown notes, newest modified first. Click a folder title to fold or unfold it; searching shows matches in every folder and hides the recent section to avoid duplicate results. The search box filters by name and text as you type; ⌘F jumps to it from either tab. 「＋ 加入資料夾」 is at the end of the list
- Optional: with [`qmd`](https://github.com/tobi/qmd) on PATH, matching notes from other qmd collections appear under 「其他地方」
- Right: one note open for editing. It saves on its own about 1 s after you stop typing, and before switching notes, closing or quitting; ⌘S saves at once. 「編輯｜預覽｜歷史」 switches between the editor, rendered Markdown (⌘E toggles these two) and the note's backed-up versions. 「歷史」 is read only: pick a version to view it, copy its text, or save it as a new note next to the original; the open note is never changed. Autosave never overwrites a note changed elsewhere and never recreates one moved or deleted elsewhere; it stops and offers the newer version, and waits while an input method is still composing. Unsaved edits pause auto-commit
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

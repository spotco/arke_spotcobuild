# 2026-12-30 — UX & Edge-Case Quirks Audit Fixes (`dev`)

Checkbox tracker for all 19 quirks surfaced by the independent `dev` (`7904b10a..HEAD`) + search/filter audit.

## High Severity (All verified failing on Linux before fix, now passing)
- [x] **#1 [Search/Filter]** `Alt+F` search popup leaks across panes and stays stranded open on keyboard focus switches (`Alt+Arrow`, `F6`, `Shift+Tab`)
- [x] **#2 [Search/Filter]** Pressing `Enter` in an empty Settings search box jumps to a stale previous search result
- [x] **#3 [Search/Filter]** Bottom pane filter (`Ctrl+F`) `Enter` launches row 0 when empty, traps focus after opening a regular file, and can open a stale item while async filter computes on large folders
- [x] **#4 [Always-Multi-Pane Pages]** One-way `Tab` / `F6` focus trap when Settings, What's New, or Welcome is docked beside a folder pane
- [x] **#5 [Keybindings]** `Ctrl+P` ("Go to folder") breaks whenever Settings › "When you open a new tab" is not `GoToFolder`
- [x] **#6 [Search/Filter]** `Ctrl+F` / `Ctrl+Shift+F` / `F6` on a failed folder or blank disc focuses an unrendered `pane-filter-box`, stranding keyboard focus

## Medium Severity
- [x] **#7 [Search/Filter]** `Ctrl+F` bottom pane filter silently intersects with an active `Alt+F` (`Here`-scope) filter
- [x] **#8 [Search/Filter]** Settings search `Up`/`Down` does not scroll the results list into view
- [x] **#9 [Always-Multi-Pane Pages]** `Ctrl+F` on Home silently closes Home; `Alt+F`/`Ctrl+Shift+F`/`Ctrl+K`/`Ctrl+L` dismiss Settings/Recycle/What's New panes
- [x] **#10 [Always-Multi-Pane Pages]** Sidebar Back button on Settings / What's New / Welcome contradicts `Ctrl+Alt+Left` (`GoBack`)
- [x] **#11 [Always-Multi-Pane Pages]** `Ctrl+,` (`open_settings`) and sidebar Recycle Bin `Enter` fail to return focus when the page is already the active tab
- [x] **#12 [Sidebar Nav]** ``Ctrl+Shift+` `` (`FocusSidebarHome`) misses the top sidebar item when Home is hidden and focus was outside the sidebar
- [x] **#13 [Sidebar Scrolling & Nav]** `reveal_tab` uses edge scroll instead of vertical centering and can clip `Pane 2+` headers; pane group headers are skipped by keyboard nav
- [x] **#14 [Live Folder Sizes & Braille Spinner]** Braille spinner freezes during `Ctrl+Shift+R` reload and on `waiting` folders, while ticking continuously in background tabs / minimized windows
- [x] **#15 [Live Folder Sizes]** Status bar selection summary hides active folder-size calculation when "Calculate folder sizes" is ON

## Low Severity
- [x] **#16 [Live Folder Sizes & Hard Refresh]** Sorting by Size after `Ctrl+Shift+R` causes a premature mid-walk row jump after the 1st subfolder finishes
- [x] **#17 [Sidebar Resize]** Clicking (without dragging) the `0 px` sidebar edge overwrites saved `sidebar_from` width
- [x] **#18 [Always-Multi-Pane Pages]** Multi-pane page polish: `dismiss_page` cross-pane jump, `Ctrl+T` on pages, stale inactive docked Home panes
- [x] **#19 [Keybindings]** `commands.rs` `TAB_STOPS` context list out of sync with `sidebar_keys.rs`

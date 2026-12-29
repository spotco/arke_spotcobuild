# UX Feedback Roadmap & Progress Plan (2026-12-28)

- **Branch:** `dev` (all implementation remains on `dev` until approved to merge into `master`)
- **Review policy:** Every milestone receives an independent read-only review on `Gemini Neon (High)`.
- **Build/test/lint policy ([AGENTS.md](../AGENTS.md)):** Full test suites (`cargo test-fast` unfiltered / `cargo test-all`), full `cargo fmt --all -- --check`, and full `cargo lint` are reserved strictly as a **pre-merge-to-`master` gate** (not run per milestone). During iteration, run **only the minimal parity / targeted tests** for the touched area and `cargo xtask i18n check` when locales change.

---

## Agreed Design Decisions

1. **New Folder hotkey:** Unbound by default (`[]`); `Ctrl+N` opens the New File / Item picker (which includes Folder as the first row), and `Ctrl+Shift+N` opens a New Window.
2. **Navigation vs. spatial pane switching:** `Alt+Left / Alt+Right / Alt+Up / Alt+Down` switch focus spatially between panes using `spotco/glazewm`'s midpoint-anchor `geometric_focus_target_index` algorithm. `GoBack / GoForward / GoUp` move to `Ctrl+Alt+Left / Ctrl+Alt+Right / Ctrl+Alt+Up` (preserving `Backspace` for Up and mouse Back/Forward buttons).
3. **`Alt+Shift+N` ("new pane to the side of current panel"):** Duplicates the active pane's current folder and splits it to the right (`DockZone::Right`) of the active pane.
4. **Local install reset:** At final install (M6), back up `%APPDATA%\Arke\settings.json` to `settings.json.bak` and erase `settings.json` so the locally installed Arke boots on 100% pure defaults.

---

## Currently Implemented & Independently Reviewed (on `dev`)

### Milestone 1 — Default Settings, Hotkeys & `Alt+Shift+N` Side Split
- **Commit:** `fd89c9c1` (`feat(settings): adopt spotco defaults, hotkeys, and Alt+Shift+N split`)
- **Independent Neon Review:** `APPROVE_WITH_MINOR` (0 blocking)
- **Implemented:**
  - Adopted portable installed settings into `Settings::default()`: `theme = Dark`, `dark_shade = Black`, `one_tab_per_folder = false`, `single_window = false`, `tags_on = false`, `compact_chrome = true`, `tab_layout = Horizontal`, `tab_strip_place = OwnRow`.
  - Added JSON-configurable `unfocused_pane_opacity: u8` (default `35`, clamped `0..=100`, backwards-compatible deserialization when omitted).
  - Updated default hotkeys: `duplicate_tab = ctrl-t`, `go_to_folder = ctrl-shift-t`, `reopen_closed_tab = []`, `quick_look = [shift-space, ctrl-q]`, `new_file = ctrl-n`, `new_window = ctrl-shift-n`, `new_folder = []`, `go_back = ctrl-alt-left`, `go_forward = ctrl-alt-right`, `go_up = ctrl-alt-up` (+ `backspace`).
  - Added `new_pane_beside` (`alt-shift-n`) duplicating the active pane's current folder into a right-hand docked split (all 17 locales).
  - Fixed `explorer/menu/sample.rs` layout index alignment when `tags_on == false`.

### Milestone 2 — File Panel Focus Dimming, Active-Only Footer, GlazeWM Spatial Nav & Expanding Narrow Filter
- **Commits:**
  - `b74519b8` (`feat(panes): dim unfocused panes, active footer, and Alt+Arrow nav`)
  - `6fae5971` (`fix(panes): fix opacity reset accounting and narrow filter blur`)
- **Independent Neon Review:** `APPROVE` (after fixing 2 blocking + 3 minor findings from initial review)
- **Implemented:**
  - Removed orange active-pane border (`active_outline`) and wash (`active_tint`); unfocused multi-pane folders and docked Home panes dim to `Settings::unfocused_pane_opacity` (default 35%); clicking anywhere in an unfocused pane activates it cleanly.
  - Registered `unfocused_pane_opacity` cleanly in Settings reset/undo accounting (`registry.rs` + `reset.rs`, all 17 locales).
  - Bottom footer bar (`status-row`, filter, folder/file toggles, view menu) renders **only on the focused/active pane** in multi-pane mode (and always in single-pane mode); switching panes closes open footer flyouts cleanly.
  - Implemented `spotco/glazewm`'s exact `geometric_focus_target_index` midpoint-anchor directional navigation for `Alt+Left/Right/Up/Down` (`focus_pane_{left,right,up,down}`, all 17 locales) using painted `DockBoundsCache::leaves` with `DockTree::layout_rects` fallback and legacy 2-pane split support, while preserving deeper-context precedence (`PathBar`, `FilterBar`, `Sidebar`, `HomePage`, `MenuEditor`, `ArkeDropdownButton`).
  - Narrow bottom filter bar (`compact`/`ultra_compact`): entering from the magnifying-glass button or `Ctrl+F` expands the filter box + filter action buttons (`Subfolders`, `Pin`, `Apply`, `Activate`, `Clear`) across the full footer width, hiding the folders/files/view controls while focused, and restores them on Esc/Apply/blur (including clicks on preview pane or empty title bar).

### Milestone 3 — File Panel Tabs Polish, Tooltips, Copy Full Path & Always-Closable Tabs
- **Commits:**
  - `742c43ad` (`fix(tabs): consistent split tab sizing/margin, path tooltip/copy, and always-closable tabs`)
  - `627e3527` (`fix(tabs): prevent narrow dock/title tab clipping and scroll overflow`)
- **Independent Neon Review:** `APPROVE_WITH_MINOR` (after fixing 2 blocking narrow-tab clipping findings from initial review)
- **Implemented:**
  - Added consistent top margin (`Workspace::dock_strip_margin()`) on top-most docked pane tab strips at the window top and unified tab strip/item sizing between single-pane and docked split modes (zero size jump when splitting/closing).
  - Added horizontal scroll (`dock-tab-scroll`) + chrome-safe minimum widths (`dock_tab_min_w`, `TITLE_TAB_MIN_W = 64`, `PINNED_TITLE_TAB_MIN_W = 88`) and inner `icon + title` `.overflow_hidden()` so narrow multi-tab strips never overlap or clip `×`.
  - Added full-filepath hover tooltip + `tab_aria_description` on docked/strip/sidebar tabs and right-click **"Copy full path"** (`sidebar.copy_full_path` + `access.copy_tab_path` across all 17 locales).
  - Fixed unclosable tabs: every tab (docked, horizontal, sidebar, pinned, narrow, sole pane tab) always renders a clickable `flex_none()` `×` close button and closes on middle-click; suppressed the floating pin drop zone in dock mode so dock drags cannot accidentally pin tabs.

### Milestone 4 — File Operations Cleanup, High-Density Source/Destination Paths & Right-Click Copy Menu
- **Commits:**
  - `7ac8faf7` (`feat(ops): drop unseen dot, add source/dest paths and copy menu`)
  - `89e95d95` (`fix(ops): preserve archive/remote parents, track live job_id in menu, intercept Esc`)
- **Independent Neon Review:** `APPROVE_WITH_MINOR` (after fixing 3 blocking findings: `archive://`/remote URL `common_parent`, live `job_id` menu tracking, and window-level `Escape` interception)
- **Implemented:**
  - Removed the yellow/orange unseen dot on File Operations for routine completions across all 4 surfaces (expanded sidebar, collapsed rail, peek overlay, title bar), keeping only active progress rings and failure/admin indicators.
  - Recorded `source_path` and `dest_path` on `op_center::Job` (with safe site-aware `common_parent` across local disk, UNC, `archive://`, and remote URLs, plus in-flight updates for async paste and `merge_folder`).
  - Redesigned the File Operations flyout (`op_view.rs`) for higher info density (`392 px` clamped width, compact rows, truncated `From` / `To` path lines rendered only when relevant, full-path hover tooltips).
  - Added right-click context menu on operation rows with **"Copy source path"** and **"Copy destination path"** (only shown when relevant, `Icon::CopyPath`, viewport-clamped, live `job_id`-backed auto-dismiss, and window-level `Escape` interception dismissing context menu first, then flyout).

### Repo Policy Update
- **Commits:**
  - `a89f12dd` (`docs(agents): reserve full cargo lint and cargo fmt as pre-merge-to-master gate`)
  - `0f24e5d6` (`docs(policy): run minimal parity tests per milestone and full suite on merge to master`)

### Milestone 5 — Always-Dock Architecture, Unified Top + Sidebar Grouped Tabs & Preview Pane Fix
- **Commit:** `fe71869a` (`feat(panes): always-on DockTree, multi-pane preview pane fix, and unified grouped tabs`)
- **Independent Neon Review:** `APPROVE` (0 blocking)
- **Implemented:**
  - Unified `Workspace` onto an always-on `DockTree` (1 pane = 1-leaf `DockTree`, N panes = N-leaf `DockTree`), retiring single-vs-split rendering divergence and keeping legacy `session.json` / saved workspaces backwards-compatible.
  - Fixed Preview Pane across 1, 2, and 3+ docked panes (removed `self.dock.is_none()` / `!self.pane.split` suppression) and added multi-pane preview pane regression tests.
  - Unified top per-pane tab strips + sidebar `Pane 1`, `Pane 2`, ... grouped tabs (with per-leaf `ScrollHandle` on `dock-tab-scroll`), resolving all 8 pre-pause test failures.

### Milestone 6 — Toggle Show Files & Toggle Show Folders Keyboard Shortcuts
- **Commit:** `cb31c157` (`feat(keys): bind Ctrl+Shift+S to toggle files and Ctrl+Alt+Shift+S to toggle folders`)
- **Independent Neon Review:** `APPROVE_WITH_MINOR` (0 blocking)
- **Implemented:**
  - Bound `ToggleShowFiles` (`ctrl-shift-s`) and `ToggleShowFolders` (`ctrl-alt-shift-s`) on `Explorer` / `commands.rs` and added localized labels across all 17 locales (`cargo xtask i18n check` passed).
  - Unbound `ToggleSyncBrowsing` (`[]`) so `ctrl-shift-s` cleanly belongs to `toggle_show_files` while keeping `ToggleSyncBrowsing` accessible via Command Palette and customizable in Settings.

### Milestone 7 — Unrestricted Sidebar & Window Sizing (Retire Collapsed Rail & Window Min-Size)
- **Commit:** `0f3d0312` (`feat(sizing): unrestricted sidebar and window sizing, retire collapsed rail`)
- **Independent Neon Review:** `APPROVE_WITH_MINOR` (0 blocking, after fixing legacy `settings.json` v5->v6 migration, `0 px` sidebar focus skipping, and dead-code findings from initial review)
- **Implemented:**
  - Retired the collapsed icon rail (`sidebar_collapsed` snap-to-rail, `render_rail`, `render_peek`, `OpButtonStyle::Rail`, `Shape::Rail`, `SidebarAction::SetSidebarPeek`) while preserving backwards-compatible JSON deserialization for legacy `"sidebar_collapsed"` / `"sidebar_peek"` keys.
  - Added `SETTINGS_VERSION = 6` + `Settings::migrate_to_6` (migrating legacy v5 `"sidebar_width": 0.0` to `-1.0` default `248 px`, and legacy `"sidebar_collapsed": true` to `0.0` hidden).
  - Enabled smooth arbitrary sidebar drag down to `0 px` with no min clamp (`F6`/`Tab`/`EditLayout` skip hidden `0 px` sidebar; dragging to `0` returns focus to active pane; negative-width clamps in `tiles.rs` & `edit_layout.rs`).
  - Removed `MIN_WINDOW = (500., 480.)` (`window_min_size: None` on workspace + Properties windows, `DEGENERATE_MIN = 1×1`, finite guards and tiny-window overlap in `window_place.rs`).

### Milestone 8 — Button Context Menu Instant-Dismiss Bug Investigation & Fix
- **Commit:** `59d6328b` (`fix(menus): prevent button context menu instant-dismiss, toggle cleanly, and preserve focus`)
- **Independent Neon Review:** `APPROVE` (0 blocking, 0 minor remaining, after refining `activate_pane` focus preservation, exporting/documenting the GPUI patch, and expanding regression test coverage)
- **Implemented:**
  - **GPUI Windows activation race (`third_party/gpui-pre-windows`, patch `0065-activation-epoch.patch`):** Added monotonic `WindowsWindowState::activation_epoch` so queued async `active_status_change` tasks superseded by a newer `WM_ACTIVATE` (e.g. stale `WA_INACTIVE` after clicking an inactive window) are dropped instead of dismissing a newly opened menu.
  - **Transient NULL foreground & inactive-open grace (`crates/ui/src/win_popup.rs`, `crates/ui/src/popup.rs`):** Added `InFront::None` for transient `GetForegroundWindow() == NULL` and tracked `seen_active` in `close_with_window` via `should_close_immediately(seen_active, front)` so transient transitions wait `FLASH` (150 ms) instead of instant-closing.
  - **Shadow pass-through & button toggle parity (`crates/ui/src/popup.rs`, `crates/app/src/workspace/`, `crates/app/src/explorer/`):** Added immediate `pass_mouse_through(window)` on shadow press, `SidebarMenuTrigger` + double-defer toggle-close suppression across `ArkeWindow` / `AllTabs` / `Workspaces` / `pane-menu` / `render_more_button`, moved `render_more_button` open from `on_mouse_down` to `on_click`, and suppressed button tooltips while menus are open.
  - **Multi-pane Click #1 focus preservation (`crates/app/src/workspace/tabs.rs`, `crates/app/src/explorer/preview.rs`):** Preserved menu/flyout focus on unfocused-pane first click via `has_menu_or_flyout_focus(window)` (guarded by `page_focus(cx).is_none()`), and closed `view_options`/`sort_options` when a pane loses active state.

### Optional Minor Polish Backlog (from M3–M5 Neon Reviews)
- **Commit:** `92ef108a` (`fix(polish): address M3-M5 minor review backlog items`)
- **Independent Neon Review:** `APPROVE_WITH_MINOR` (0 blocking; misplaced doc comment in `recycle_bin.rs` fixed before commit)
- **Implemented:**
  - `crates/app/src/op_center.rs`: returned `None` for `Site::Unknown` in `parent_folder`, normalized off-disk URL/archive joins via `arke_core::site::canonical` (`join_child`) in `paths_for_op` and `paths_for_undo`, and added cross-platform unit test coverage.
  - `crates/app/src/explorer/ops.rs`: cleared initially recorded move `source_path` via `AppEvent::OpPaths` if `NewFolder` fails before the move starts in `move_into_new_folder`.
  - `crates/app/src/workspace/tabs.rs`, `recycle_page.rs`, `recycle_bin.rs`: included in-page Recycle Bin ask/menu (`recycle_has_overlay`) and active `Explorer::context_menu` in `has_higher_escape_overlay`.
  - `crates/app/src/workspace/dock.rs`: called `self.sync_tabs_from_dock()` instead of `self.sync_active_from_dock()` in `open_folder_in_dock_leaf` (per-leaf `ScrollHandle` on `dock-tab-scroll` was already folded into M5 `fe71869a`).

---

## Remaining (Pre-Merge-to-`master` Gate & Windows Local Install)

### Milestone 9 — Final Pre-Merge Verification Gate, Build & Clean-Default Local Install (Windows)
- Run full pre-merge gate on Windows before merging `dev` -> `master`:
  - `cargo fmt --all -- --check`
  - `cargo lint` (`clippy --workspace --all-targets -- -D warnings`, 0 warnings, 0 `#[allow]`)
  - `cargo xtask i18n check`
  - `cargo xtask gpui-patches check`
  - Full `cargo test-fast` (`arke-app`) + `cargo nextest run --workspace` (noting known host-env `.git` temp / locked-RAR quirks verified separately).
- Build optimized Windows binary via `cargo fast-build` (`target\release-fast\arke.exe`).
- Stop running Arke (`arke --quit` / stop remaining `arke*` processes) and install `target\release-fast\arke.exe` to `%LOCALAPPDATA%\Programs\Arke\arke.exe` (verifying SHA-256).
- Back up `%APPDATA%\Arke\settings.json` to `%APPDATA%\Arke\settings.json.bak` and erase `%APPDATA%\Arke\settings.json` so locally installed Arke boots on 100% pure defaults.
- Keep `dev` ready for user approval before merging to `master`.

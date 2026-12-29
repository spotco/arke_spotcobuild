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
- **Commit:** `a89f12dd` (`docs(agents): reserve full cargo lint and cargo fmt as pre-merge-to-master gate`)

---

## In-Progress (Paused WIP Checkpoint on `dev`)

### Milestone 5 — Unified Top + Sidebar Tabs Grouped by Pane
- **Status:** Core implementation written and compiling (committed as WIP checkpoint on `dev`); **662/670** focused tests passed before pause, with **8 remaining test failures** and independent Neon review still to complete.
- **Already implemented in WIP commit:**
  - Removed the mutually exclusive "tabs on side vs. tabs on top" split so top tab strips (single-pane + per-pane docked strips) and the sidebar `Tabs` section always show together.
  - Removed `tab_layout_button` ("Move tabs to sidebar/top") from top strips, title bar, sidebar heading, Settings, and Layout Editor while keeping `settings.json` backwards-compatible with legacy `"tab_layout"` / `"tab_strip_place"` keys.
  - Built `PaneTabGroup` grouping in `SidebarProps` / `TabsProps` (`Pane 1`, `Pane 2`, ... using `sidebar.pane_heading` across all 17 locales) covering recursive dock mode, legacy 2-pane splits, and single-pane mode.
  - Rendered clickable pane group headers (`sidebar-pane-group-{n}`) and indented per-pane tab rows (with full-path tooltip, always-visible `×`, middle-click close, right-click `tab_menu`, and drag-to-pane support).
  - Folded in M3 Minor #1 (`DockBoundsCache::strip_tab_at` gated on owning strip bounds).
- **Still needed to complete M5:**
  1. Fix the 8 remaining test failures from the pre-pause focused run:
     - `tests::sidebar_sections::sections_collapse_independently`
     - `tests::sidebar_sections::the_headings_open_the_sections_menu_with_the_tabs_on_top`
     - `tests::source_checks::every_place_that_takes_a_drop_is_listed`
     - `tests::sidebar_sections::the_tab_list_has_a_scrollbar_once_full`
     - `tests::settings_page::a_folder_to_exclude_is_found_by_name`
     - `tests::tabs::saved_workspaces_save_open_and_show_in_ctrl_t`
     - `tests::tabs::synchronized_browsing_repeats_moves_in_the_other_pane`
     - `tests::tabs_and_panes::split_panes_copy_to_the_other_side_and_switch_with_tab`
  2. Run `cargo xtask i18n check` and focused `cargo test-fast dock_panes tab_strip tabs sidebar edit_layout compact_chrome settings source_checks`.
  3. Run independent `Gemini Neon (High)` review of M5 and fix any findings.

---

## Still Planned (Recommended Sequenced Roadmap on Resume)

> **Sequencing rationale:** Unifying `Workspace` onto an always-on `DockTree` (eliminating the "single pane" vs. "split window tab mode" split) belongs **first** alongside finishing M5 — it directly fixes the broken preview pane in split/docked mode and gives both top per-pane strips and the sidebar pane-grouped tab list a single clean architecture. Next come the small hotkey addition (M6), unrestricted sidebar & window sizing (M7), the targeted popup/context-menu instant-dismiss bug hunt (M8), and the final pre-merge gate + clean-default local install (M9). Every milestone continues to get an independent `Gemini Neon (High)` review.

### Milestone 5 (Complete & Expand) — Always-Dock Architecture, Unified Top + Sidebar Grouped Tabs & Preview Pane Fix
- **Why combined:** Eliminating the "single pane" / legacy `Sides` special mode so `DockTree` is **always** active (1 pane = 1-leaf `DockTree`, N panes = N-leaf `DockTree`) removes the architectural root cause behind both single-vs-split divergence and the broken preview pane in dock mode.
- **Tasks:**
  1. **Always-on `DockTree` (no "single pane" or "split window tab mode" special path):**
     - Replace `dock: Option<DockTree>` + `collapse_dock_if_single()` + legacy `Sides` / `Tab::is_split()` dual paths with a single non-optional `DockTree` that always owns pane layout from 1 leaf through N leaves.
     - Single-pane and multi-pane windows render through the exact same `render_dock_area` / `render_dock_leaf` / `render_dock_tab_strip` pipeline (same top margin, same tab geometry, same drag-to-dock, same sidebar pane grouping).
     - Keep legacy `session.json` / saved workspaces backwards-compatible (auto-upgrading saved legacy 1-pane or 2-pane `split` sessions cleanly into `DockTree`).
  2. **Fix Preview Pane across all pane counts (1..N):**
     - Remove the broken `self.dock.is_none()` gate on `shared_preview` (`crates/app/src/workspace/panes.rs:294`) and the `!self.pane.split` suppression in `crates/app/src/explorer/view.rs:532`.
     - Ensure toggling the Preview Pane works reliably whether 1, 2, or N panes are open (per-pane preview or unified workspace preview — working identically with no "split mode" breakage).
  3. **Finish M5 sidebar grouped tabs & tests:**
     - Resolve the 8 remaining pre-pause test failures (`sidebar_sections`, `source_checks`, `settings_page`, `tabs`, `tabs_and_panes`) under the unified always-dock model.
     - Add GPUI tests verifying preview pane works in 1-pane, 2-pane, and 3-pane docked layouts, and verifying sidebar grouped tabs (`Pane 1`, `Pane 2`, ...) stay in sync across all operations.
     - Run `cargo xtask i18n check` and focused `cargo test-fast`, then complete independent `Gemini Neon (High)` review.

### Milestone 6 — Toggle Show Files & Toggle Show Folders Keyboard Shortcuts
- **Tasks:**
  1. Add `ToggleShowFiles` (`ctrl-shift-s`) and `ToggleShowFolders` (`ctrl-alt-shift-s`) actions on `Explorer` wired to `Explorer::toggle_show_files` / `Explorer::toggle_show_folders` (`crates/app/src/explorer/footer.rs:1331-1337`).
  2. Register commands `"toggle_show_files"` (`["ctrl-shift-s"]`) and `"toggle_show_folders"` (`["ctrl-alt-shift-s"]`) in `crates/app/src/commands.rs` and add localized labels across all 17 locales in `crates/app/locales/workspace.yml`.
  3. **Conflict resolution note:** `ctrl-shift-s` is currently bound to `ToggleSyncBrowsing` (`commands.rs:263`, `workspace.rs:217`). Unbind `ToggleSyncBrowsing`'s default hotkey (`[]`) so `ctrl-shift-s` cleanly belongs to `toggle_show_files` (keep `ToggleSyncBrowsing` runnable via Command Palette and customizable in Settings).
  4. Add GPUI tests verifying `ctrl-shift-s` toggles files, `ctrl-alt-shift-s` toggles folders, and `commands_agree_with_defaults` passes; complete independent `Gemini Neon (High)` review.

### Milestone 7 — Unrestricted Sidebar & Window Sizing (Remove Minimized Sidebar & Window Min-Size)
- **Tasks:**
  1. **Remove minimized/collapsed sidebar concept & sidebar min-width restriction:**
     - Remove collapsed rail mode (`sidebar_collapsed` snap-to-rail, `rail.rs` collapsed rail switching, `sidebar_peek` hover-reveal overlay) and remove any minimum width clamp on sidebar resizing (`SIDEBAR_MIN` / snap threshold).
     - Allow the sidebar divider to drag smoothly to **any** width (including arbitrarily narrow / down to `0 px`), allowing content to clip cleanly rather than snapping or refusing to shrink.
     - Preserve backwards-compatible deserialization of legacy `"sidebar_collapsed"` / `"sidebar_peek"` keys in `settings.json` (no unread warnings).
  2. **Remove window minimum size restriction:**
     - Remove `MIN_WINDOW = (500., 480.)` enforcement (`crates/app/src/window_place.rs:36-63, 97, 288`, `crates/app/src/app_windows.rs:582`, `crates/app/src/properties/window.rs:69`), passing `window_min_size: None` (and clamping restored sizes only against degenerate `<= 0` dimensions) so windows can be resized arbitrarily small even when elements clip.
  3. Add GPUI/unit tests verifying smooth arbitrary sidebar resizing (including very narrow / `0 px` widths without snapping to a rail) and unrestricted window sizing; complete independent `Gemini Neon (High)` review.

### Milestone 8 — Button Context Menu Instant-Dismiss Bug Investigation & Fix
- **Symptom:** Intermittently, clicking a button that opens a context menu causes the menu to flash and disappear instantly; clicking the button a second time opens the menu normally.
- **Investigation targets:**
  - Audit popup/menu open vs. dismiss lifecycle across `crates/ui/src/popup.rs` (Win32 foreground/z-order check `"menu closes: in front of its window is another program's ..."`, `WM_ACTIVATE` / `MA_NOACTIVATE` timing, first-frame focus/pointer check), `crates/app/src/workspace/sidebar/menu.rs`, `crates/app/src/workspace/render.rs`, `crates/app/src/explorer/menu/` (and `menu_warm`), `crates/app/src/explorer/toolbar.rs`, `crates/app/src/explorer/footer.rs`, and `crates/app/src/explorer/top_bar.rs`.
  - Specifically check for: (a) `on_mouse_down` / `capture_any_mouse_down` click-outside dismissal firing on the same click or stale pointer-down state (`held_buttons` / `drop_stale_menu`), (b) Win32 popup window creation race where `GetForegroundWindow()` or `WindowFromPoint` sees an old/transient state on the opening frame, and (c) toggle-button state races where opening and closing collide on the same frame.
- **Deliverable:** Reproduce reliably in a test (or instrumented trace), fix the root cause cleanly, add regression test(s), and complete independent `Gemini Neon (High)` review.

### Optional Minor Polish Backlog (from M3/M4 Neon reviews, fold in before M9)
- `crates/app/src/op_center.rs`: return `None` for `Site::Unknown` in `parent_folder` and use `arke_core::site::canonical` when joining remote URL destinations in `paths_for_op`.
- `crates/app/src/explorer/ops.rs`: clear initially recorded move `source_path` if `NewFolder` fails before the move starts in `move_into_new_folder`.
- `crates/app/src/workspace/tabs.rs`: include in-page `RecycleBin` ask/menu and `Explorer::context_menu` in `has_higher_escape_overlay`.
- `crates/app/src/workspace/dock.rs`: track a per-leaf `ScrollHandle` on `dock-tab-scroll` to auto-reveal newly active off-screen tabs.

### Milestone 9 — Final Pre-Merge Verification Gate, Build & Clean-Default Local Install
- Run full pre-merge gate:
  - `cargo fmt --all -- --check`
  - `cargo lint` (`clippy --workspace --all-targets -- -D warnings`, 0 warnings, 0 `#[allow]`)
  - `cargo xtask i18n check`
  - Full `cargo test-fast` (`arke-app`) + `cargo nextest run --workspace` (noting known host-env `.git` temp / locked-RAR quirks verified separately).
- Build optimized Windows binary via `cargo fast-build` (`target\release-fast\arke.exe`).
- Stop running Arke (`arke --quit` / stop remaining `arke*` processes) and install `target\release-fast\arke.exe` to `%LOCALAPPDATA%\Programs\Arke\arke.exe` (verifying SHA-256).
- Back up `%APPDATA%\Arke\settings.json` to `%APPDATA%\Arke\settings.json.bak` and erase `%APPDATA%\Arke\settings.json` so locally installed Arke boots on 100% pure defaults.
- Keep `dev` ready for user approval before merging to `master`.

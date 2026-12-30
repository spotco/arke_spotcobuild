# Plan: Hotkeys, Home & Collapsed Sidebar Cleanup, Live Folder Sizes & Sidebar Navigation (2026-12-29)

- **Date:** 2026-12-29
- **Branch:** `dev` (all milestones stay on `dev` until pre-merge verification gate & promotion to `master`)
- **Review policy:** Every milestone receives an independent read-only review via `code-reviewer` on `Gemini Neon (High)`.
- **Build/test/lint policy ([AGENTS.md](../AGENTS.md)):** Run only minimal parity / targeted tests covering each touched area during iteration (plus `cargo xtask i18n check` whenever locales change). Reserve the full test suite, full `cargo fmt --all -- --check`, and full `cargo lint` strictly for the pre-merge-to-`master` gate.

---

## Agreed Design Decisions

1. **Popup search menu hotkey (`[1]`):** Rebind `focus_filter` (`FocusFilter`) from `alt-shift-f` to `alt-f`.
2. **Home top "Search this PC" bar (`[2a]`):** Remove Home's top title bar (`home_title_row`) and its `"Search this PC"` search box (`HomePage::search`, `FilterPage for HomePage`, `search_from_home`, and Home path-row search box) so Home renders flush without pushing content down. Keep `Ctrl+K` (`FocusComputerSearch`) and the `Alt+F` popup search menu's `"Search this PC"` scope intact.
3. **Sidebar "collapsed" code removal (`[2b]`):** Completely remove all dormant/legacy collapsed icon-rail and hover-peek code (`Peek`, `Held`, `rename_peek`, `hold_peek`, `end_rename_peek`, `drawer_travel`, `peek_pointer_moved`, `peek_pointer_left`, `close_peek_soon`, `watch_pointer_exit`, `fade_out_peek`, `sidebar_is_rail()`, `theme::sidebar_collapsed()`, `theme::set_sidebar_collapsed()`, `theme::rail_w()`, `peek: bool` branches across `rail.rs`/`sidebar.rs`/`op_view.rs`, `Settings::sidebar_collapsed`, `Settings::sidebar_peek`, and `expand_cue` rail slide), while keeping `Ctrl+B` (`ToggleSidebar`) and the `sidebar-toggle` button smoothly hiding/showing the sidebar between `0 px` and its saved width. Preserve backwards-compatible JSON deserialization for legacy settings files without keeping live `sidebar_collapsed`/`sidebar_peek` fields or settings.
4. **Progressive folder sizes, Braille spinner & `Ctrl+Shift+R` hard refresh (`[3]`):**
   - Stream cumulative estimated folder sizes from background `dirsize` walks via a throttled progress callback so users see folder sizes increment live as workers scan.
   - Render an animated Braille spinner (`⣾⣽⣻⢿⡿⣟⣯⣷`, e.g. `0 B ⣾`, `14.2 MB ⣽`) in the Size column while a folder is calculating or incomplete, driven by a lightweight timer active only while computing (zero idle CPU cost).
   - Add `HardRefresh` (`ctrl-shift-r`, `cmd.hard_refresh` in all 17 locales) that evicts all cached folder size data for the current folder and all its subfolders (`SharedSizes` subtree eviction + ancestor outdating + clearing in-memory `FolderSizes` and `asked_sizes`), bypasses index/cache reuse for that refresh so fresh walks run from `0 B ⣾`, clears icon/media/listing caches, and performs all regular `Refresh` work.
5. **Pane split & palette hotkeys (`[4a]`):**
   - `Ctrl+P` → `OpenPalette` (`go_to_folder`, moved from `Ctrl+Shift+T`; typing `>` runs commands, matching VS Code).
   - `Ctrl+Shift+P` → stays `OpenCommandPalette` (`command_palette`, "Show all commands").
   - `Ctrl+Shift+T` → `NewPaneBeside` (`new_pane_beside`, replacing `Alt+Shift+N`), duplicating active pane's folder into a side split (`DockAxis::Horizontal`).
   - `Ctrl+Alt+T` → new `NewPaneBelow` (`new_pane_below`, `cmd.new_pane_below` in all 17 locales), duplicating active pane's folder into a vertical split below (`DockAxis::Vertical`).
6. **``Ctrl+` `` & 4-way sidebar arrow navigation (`[4b]`):**
   - Bind ``ctrl-` `` to `FocusSidebarTab` (`focus_sidebar_tab`, `cmd.focus_sidebar_tab` in all 17 locales): focuses the sidebar and places the keyboard cursor directly on the active tab in the sidebar's Tabs list (expanding collapsed Tabs if needed).
   - Register sidebar tab rows (and pane headers where appropriate) in `SidebarKeys` under `Part::Tabs` (between `Part::Above` and `Part::Below`) with scroll reveal via `tabs_scroll`.
   - Support all 4 arrow keys across the sidebar, including 2D grid navigation on Favorites tiles (Left/Right move across columns within a row; Up/Down move vertically by column and exit cleanly to adjacent rows above/below).
   - Arrow Up from the top of the Tabs group moves to the bottom of the upper panel group (`Part::Above`, e.g., Network / last drive).
   - Arrow Down from the last tab continues into any `Part::Below` sections and then the bottom foot icon row (`Part::Foot`: Settings, Workspaces, Shelf, Recycle Bin), and Arrow Down from the foot row wraps cyclically back to the top (Home).
   - `Escape` refocuses the active pane; `Enter` on a tab focuses that tab's pane; `Enter` on a folder opens that folder in the current pane.

---

## Milestones

### Milestone 1 — Hotkeys & Vertical Pane Split (`[1]` & `[4a]`)
- **Files:** `crates/app/src/commands.rs`, `crates/app/src/workspace.rs`, `crates/app/src/workspace/dock.rs`, `crates/app/src/workspace/render.rs`, `crates/app/src/explorer.rs`, `crates/app/locales/workspace.yml`, affected tests (`dock_panes.rs`, `tests_commands.rs`, `top_bar.rs`, `search.rs`, `pane_filter.rs`, `page_filter.rs`, `tabs.rs`, `tabs_and_panes.rs`, `new_file_palette.rs`, `folder_views.rs`, `narrow_window.rs`, `title_bar_tabs.rs`, `a11y_tree.rs`, `text_input_menu.rs`, `small_behaviors.rs`).
- **Verification:** `cargo xtask i18n check` + targeted tests for `commands`, `dock_panes`, `pane_filter`, `page_filter`, `new_file_palette`.
- **Review:** Independent `code-reviewer` on `Gemini Neon (High)`.

### Milestone 2 — Remove Home Top "Search this PC" Bar & Legacy Sidebar Collapsed/Peek Code (`[2]`)
- **Files:** `crates/app/src/home.rs`, `crates/app/src/workspace/home_page.rs`, `crates/app/src/workspace/panes.rs`, `crates/app/src/workspace/pages.rs`, `crates/app/src/workspace/rail.rs`, `crates/app/src/workspace/sidebar.rs`, `crates/app/src/workspace/render.rs`, `crates/app/src/workspace/look.rs`, `crates/app/src/workspace/shelf_view.rs`, `crates/app/src/workspace/workspace_card.rs`, `crates/app/src/workspace/place_rename.rs`, `crates/app/src/workspace/sidebar/favorites.rs`, `crates/app/src/workspace/sidebar/layout.rs`, `crates/app/src/explorer/op_view.rs`, `crates/app/src/settings.rs`, `crates/app/src/settings/read.rs`, `crates/ui/src/theme.rs`, `crates/app/locales/settings.yml`, affected tests (`home`, `scale`, `narrow_window`, `compact_chrome`, `a11y_tree`, `page_filter`, `top_bar`).
- **Verification:** `cargo xtask i18n check` + targeted tests for `home`, `scale`, `compact_chrome`, `narrow_window`, `page_filter`.
- **Review:** Independent `code-reviewer` on `Gemini Neon (High)`.

### Milestone 3 — Live Folder Size Progress, Animated Braille Spinner & `Ctrl+Shift+R` Hard Refresh (`[3]`)
- **Files:** `crates/core/src/dirsize.rs`, `crates/app/src/explorer.rs`, `crates/app/src/explorer/sizes.rs`, `crates/app/src/explorer/events.rs`, `crates/app/src/explorer/navigation.rs`, `crates/app/src/explorer/asked_sizes.rs`, `crates/app/src/explorer/view/cells.rs`, `crates/app/src/explorer/view/list.rs`, `crates/app/src/explorer/hover_info.rs`, `crates/app/src/explorer/selection_totals.rs`, `crates/app/src/commands.rs`, `crates/app/locales/workspace.yml`, tests (`dirsize`, `folder_sizes`, `status_chip`, `views`, `pane_footer`, `tests_commands`).
- **Verification:** `cargo xtask i18n check` + `cargo test -p arke-core --lib dirsize` + targeted `arke-app` tests (`folder_sizes`, `status_chip`, `pane_footer`, `tests_commands`).
- **Review:** Independent `code-reviewer` on `Gemini Neon (High)`.

### Milestone 4 — ``Ctrl+` `` Focus Current Tab in Sidebar & 4-Way Sidebar Arrow Navigation (`[4b]`)
- **Files:** `crates/app/src/commands.rs`, `crates/app/src/workspace.rs`, `crates/app/src/workspace/render.rs`, `crates/app/src/workspace/sidebar.rs`, `crates/app/src/workspace/sidebar_keys.rs`, `crates/app/src/workspace/sidebar/layout.rs`, `crates/app/src/workspace/sidebar/tabs.rs`, `crates/app/src/workspace/sidebar/tiles.rs`, `crates/app/locales/workspace.yml`, tests (`sidebar_keys`, `tests_commands`, `a11y_tree`).
- **Verification:** `cargo xtask i18n check` + targeted tests (`sidebar_keys`, `tests_commands`).
- **Review:** Independent `code-reviewer` on `Gemini Neon (High)`.

### Post-Implementation (Pre-Merge-to-`master` Gate — Deferred Until Approval)
- Full `cargo fmt --all -- --check`, `cargo lint`, `cargo xtask i18n check`, and full test suite on promotion to `master`.

---

## Execution Log (`dev`)

| Milestone | Commit | Independent `Gemini Neon (High)` Review | Parity Verification |
| --- | --- | --- | --- |
| **M1 — Hotkeys & Vertical Split (`[1]`, `[4a]`)** | `7904b10a` | `APPROVE_WITH_MINOR` (0 blocking; minor test fixes applied) | `cargo xtask i18n check` + `ctrl_p_alt_f_and_split_hotkeys_work`, `tests_commands` |
| **M2 — Home Search Bar & Collapsed Sidebar Cleanup (`[2]`)** | `63a3cdb3` | `APPROVE_WITH_MINOR` (0 blocking after re-review; minor `.flex()` applied) | `cargo xtask i18n check` + `page_filter`, `scale`, `narrow_window`, `compact_chrome`, `title_bar_tabs`, `keyboard_reach` |
| **M3 — Live Folder Sizes, Braille Spinner & `Ctrl+Shift+R` (`[3]`)** | `89113938` | `APPROVE_WITH_MINOR` (0 blocking after re-review; minor `shown.request` sync applied) | `cargo xtask i18n check` + `arke-core` (`dirsize`, `service`) + `arke-app` (`folder_sizes`, `cells`, `tests_commands`) |
| **M4 — ``Ctrl+` `` Tab Focus & 4-Way Sidebar Nav (`[4b]`)** | `6582ae2f` | `APPROVE` (0 blocking after re-review) | `cargo xtask i18n check` + `sidebar_keys` (new cross-platform tests), `sidebar_sections`, `arrange`, `tests_commands` |

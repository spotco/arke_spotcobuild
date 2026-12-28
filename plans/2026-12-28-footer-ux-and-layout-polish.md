# Plan: Footer UX Polish, Filter Action Bar, Folder Sort Cycle & Tight Left Inset

- **Date:** 2026-12-28
- **Branch:** `dev`
- **Follow-up to:** `plans/2026-12-28-pane-filter-and-subfolders.md` (#381)

---

## 1. Goals & Visual/UX Requirements

Six cohesive improvements to bring the pane footer and file list layout to full visual and behavioral parity:

1. **Distinct filled/outline bottom-right folder & file toggle icons (`footer-toggle-folders`, `footer-toggle-files`)**
   - At 12 px (`theme::icon_sm()`), the previous outline-only `Icon::Folder` and `Icon::PageLine` glyphs looked too similar.
   - Replace with dedicated high-clarity 16×16 SVGs tailored for 12 px rendering:
     - **Folder**: wide landscape silhouette with a prominent stepped top-left tab.
     - **File**: narrow tall portrait page with a bold top-right dog-ear fold and interior horizontal text lines.
   - **Selected (category shown):** filled-in solid icon (`Icon::FolderFilled`, `Icon::FileFilled`).
   - **Unselected (category hidden):** outline icon (`Icon::FolderOutline`, `Icon::FileOutline`).

2. **Bottom-right 3-way Folder Sort Order cycle toggle (`footer-folder-order`)**
   - Placed directly between the file count toggle (`footer-toggle-files`) and the view-mode trigger (`footer-view-mode`), separated cleanly.
   - Cycles per-pane (and persists with per-folder view memory when enabled) through three modes:
     1. **Folders first, then files** (`Icon::FoldersFirst`: folder silhouette over a horizontal bar) → sets `FolderOrder::AlwaysFirst` (folders always lead regardless of sort direction).
     2. **Files first, then folders** (`Icon::FilesFirst`: file silhouette over a horizontal bar) → sets `FolderOrder::FilesFirst` (files always lead regardless of sort direction).
     3. **Files and folders mixed** (`Icon::FoldersMixed`: overlapping file & folder glyph) → sets `FolderOrder::Mixed`.
   - Backed by a new `SortSpec::files_first: bool` field in `arke-core`, `FolderOrder::FilesFirst` in `arke-app` settings/sort flyout, and a registered `CycleFolderSortOrder` command (`cmd.cycle_folder_order`) so shortcuts are user-bindable and tooltips format dynamically via `commands::with_key`.
   - Also propagates immediately to `SubfolderService::set_sort` when flattened subfolders mode is active.

3. **Filtered `<matched>/<total>` ratio counts on bottom-right folder & file toggles**
   - When a filter is active (`is_filtering()`: bottom-left pane filter, top-bar text filter, or facet filter):
     - Display `<matched>/<total>` on each button (e.g. `90/115` folders, `123/188` files).
     - `matched` counts come from `base_view()` (after text/facet filter, *before* folder/file category toggles); `total` counts come from `source_entries()` (the unfiltered root or flattened subfolder listing).
   - When no filter is active, display `<total>` (e.g. `8`, `8` or `115`, `188` when subfolders are active).
   - Turning a category toggle OFF keeps its accurate `<matched>/<total>` count visible so the user always knows what re-enabling it will show.

4. **Bottom-left filter bar action buttons (verified against live reference behavior)**
   - Right of `pane-filter-box`, grouped cleanly in `pane-filter-group`:
     - **Always shown:**
       1. **Toggle Subfolders** (`footer-toggle-subfolders`, `Icon::Subfolders`, `Ctrl+E`).
     - **Shown when the pane filter has text (`pane_filter_active()`):**
       2. **Reset / Retain filter on folder change toggle** (`footer-filter-pin`):
          - Default (`keep_filter_on_nav == false`): slashed pin (`Icon::PinOff`), tooltip `"Reset filter on folder change."` — navigating to another folder clears the pane filter.
          - Active (`keep_filter_on_nav == true`): solid/upright pin (`Icon::Pin`) with accent highlight, tooltip `"Retain filter on folder change."` — navigating to another folder preserves `footer.filter_text` and applies it to the newly loaded folder.
       3. **Apply filter to folder** (`footer-filter-apply`, `Icon::Check`, `Shift+Enter`) — shown while the pane filter input is **focused** and has text:
          - Commits the current filter text (`applied_filter`) to the folder and returns keyboard focus to the file list while keeping the filter active.
          - Bound to `Shift+Enter` inside the `PaneFilter` key context (`ApplyPaneFilter` action).
       4. **Activate selection** (`footer-filter-activate`, `Icon::Return`, `Enter`) — shown while the pane filter input is **focused** and has text:
          - Opens/activates the selected/cursor item (or first visible match) — navigates into a folder or opens a file (matching `Enter` in the filter box).
       5. **Revert / Remove filter** (`pane-filter-clear`, `Icon::Close`, `Escape`) — moved from inside the text input to the trailing slot of `pane-filter-group`:
          - While focused/editing: tooltip `"Revert filter changes"` — restores `applied_filter` (empty if none was applied yet) and returns focus to the file list.
          - While unfocused (filter applied): tooltip `"Remove filter"` — clears the filter completely and returns focus to the file list.
   - Ultra-narrow panes (`paper_width < 280 px`) continue collapsing gracefully so trailing footer controls never clip off-screen.

5. **Remove duplicated `"N items"` label beside the bottom-left filter bar**
   - Because `pane-filter-box` already shows `"Filter N items"` in its placeholder (and bottom-right shows exact folder/file counts), the redundant `"N items"` / `"M of N items"` text in `status-row-info` is removed in folder mode when `pane-filter-group` is shown.
   - Preserve all non-duplicate informational status items in `status-row-info`: subfolder scanning/truncation notices, content-search status, hidden item count, cached-folder state, loading/held-up text, and folder size (when enabled).
   - Keep `status_line()` (screen-reader `Role::Status` label and window status bar) intact so accessibility announcements remain complete.
   - Add `"Show folder size"` / `"Hide folder size"` to the status row right-click menu (`open_status_menu`) so folder total size calculation remains discoverable and toggleable without the duplicate item count label.

6. **Remove excess left dead space/padding in the file browser section**
   - Previously `theme::list_inset()` (`12 / 16 / 20 px`) + `layout::row_pad_l()` (`12 px`) created `28 px` of dead left space at Standard density, far wider than the ~`6 px` gap between the path bar and the top of the file browser.
   - Tighten `theme::list_inset()` to `by_room(4., 6., 8.)` (preserving a slim marquee-start gutter beside rows) and `layout::row_pad_l()` to `theme::s_8()` (`8 px`), reducing total icon inset from `28 px` to `14 px` (matching the path bar's tight visual framing).
   - Align `status-row` leading padding to `theme::list_inset()` (`theme::s_4()` when ultra-compact) so the bottom-left filter box lines up cleanly with the left edge of the file rows.
   - Clamp `view/photos.rs` timeline left padding (`(theme::list_inset() - theme::s_8()).max(px(0.))`) so compact/standard densities never produce negative padding.
   - Update `layout::row_chrome()` so horizontal chrome math stays exact with `row_pad_l()`.

---

## 2. File-by-File Implementation Map

| Area | Files |
|---|---|
| Icons & Assets | `crates/ui/assets/icons/{folder-outline,folder-filled,file-outline,file-filled,folders-first,files-first,folders-mixed,pin-off,return}.svg`, `crates/ui/src/assets.rs` |
| Core Sorting (`FilesFirst`) | `crates/core/src/sort.rs` (`SortSpec::files_first`, `with_files_first`, `folders_lead`, `toggled`, unit tests) |
| Settings & Folder Views | `crates/app/src/settings.rs` (`FolderOrder::FilesFirst`), `crates/app/src/explorer/folder_view.rs`, `crates/app/src/explorer/sortopts.rs`, `crates/app/src/workspace/settings_panel/sorting.rs`, `crates/app/src/explorer/groups.rs` |
| Commands & Keybindings | `crates/app/src/commands.rs` (`cycle_folder_order`), `crates/app/src/explorer.rs` (`CycleFolderSortOrder`, `ApplyPaneFilter`, `PaneFilter` `shift-enter` binding) |
| Footer & Status Row | `crates/app/src/explorer/footer.rs`, `crates/app/src/explorer/status_chip.rs`, `crates/app/src/explorer/navigation.rs`, `crates/app/src/explorer/menu.rs`, `crates/app/src/explorer/menu/tags.rs`, `crates/app/src/explorer/menu/commands.rs` |
| Tight Left Inset | `crates/ui/src/theme.rs`, `crates/app/src/explorer/layout.rs`, `crates/app/src/explorer/view/photos.rs` |
| Locales (all 17) | `crates/app/locales/browse.yml`, `crates/app/locales/workspace.yml` |
| Tests | `crates/core/src/sort.rs`, `crates/app/src/tests/pane_filter.rs`, `crates/app/src/tests/pane_footer.rs`, `crates/app/src/tests/status_chip.rs`, `crates/app/src/tests/list_inset.rs`, `crates/app/src/tests/views.rs`, `crates/app/src/tests/sort_options.rs`, `crates/app/src/tests/archives.rs`, `crates/app/src/workspace/settings_panel/sorting.rs` |

---

## 3. Verification Plan

- `cargo nextest run -p arke-core --lib` (including new `files_first` sort tests)
- `cargo test-fast pane_filter`
- `cargo test-fast pane_footer`
- `cargo test-fast status_chip`
- `cargo test-fast list_inset`
- `cargo test-fast sort_options`
- `cargo test-fast views`
- `cargo test-fast column_view`
- `cargo test-fast archives`
- `cargo test-fast source_checks`
- `cargo test-fast tests_commands`
- `cargo test-fast a11y_tree`
- `cargo test-fast keyboard_reach`
- `cargo test-fast narrow_window`
- `cargo fmt --all -- --check`
- `cargo lint`
- `cargo dev-build`

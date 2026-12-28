# Architecture Plan: FilePilot-Style Pane Filter + Toggle Subfolders

Date: 2026-12-28  
Branch: `dev` (`E:\dev\arke_spotcobuild`)  
Backlog item: `SpotcoAgentComms/arke/active.md` #1 ("FilePilot-style Current Folder Filter")

---

## 1. Goal & Parity Target

Bring FilePilot's bottom-left live filter bar and adjacent **Toggle Subfolders** (`Ctrl+E`) control to every Arke explorer pane, while fitting cleanly inside Arke's crate architecture, GPUI theme/design rules, locale system, and shared visible-items filter invariant.

### Target User Experience
1. **Bottom-left Pane Filter (`pane-filter-box`)**:
   - Lives at the leading edge of each pane's bottom footer (`status-row`), directly below the file list so it never covers rows and stays per-pane in split view.
   - Displays a leading search icon, compact live text input with a dynamic item-count placeholder (e.g., `Filter 16 items`, updating live to `Filter 303 items` as subfolders stream in), and an inline clear (`×`) button when non-empty.
   - Filters the pane's visible files and folders live as you type, reusing Arke's `arke_core::filter` / `Query` engine (case-insensitive substring, space-separated AND terms, `!exclude`, `^prefix`, `suffix$`, pinyin, `ext:`, `type:`, `size:`, `dm:`, path matching when `/` or `\` is typed, and similar-name fallback).
   - `Down` focuses the file list; `Enter` opens the cursor/first visible item; `Escape` clears the filter and returns focus to the file list.
2. **Toggle Subfolders Button (`footer-toggle-subfolders`, `Ctrl+E`)**:
   - Sits directly beside the bottom-left filter box inside the same bottom-left control group (`pane-filter-group`), using Arke's `Icon::Subfolders`.
   - **Off (default):** lists only items in the current folder; muted icon, tooltip explains only current-folder items are listed + dynamic shortcut hint.
   - **On:** accented active state (`theme::signal()` + `theme::on_signal()`), tooltip explains all items including subfolders are listed + dynamic shortcut hint.
   - Seamlessly populates **all subfolder folders and files** directly in the current pane's view (Details, List, Icons, Photos, Columns), **dynamically streaming** batches onto the screen as they are scanned so the UI remains 100% responsive even on huge directories or slow network shares.
   - Items inside subfolders display a subtle inline relative-path crumb right after their filename in Details/List rows (e.g., `development.log › log`, `server.pid › tmp\pids`), and items inside hidden ancestor folders are dimmed cleanly.
   - Composes seamlessly with the bottom-left filter, top-bar `Here` filter, footer Folders/Files category toggles & counts, sorting, grouping, hidden-item visibility (`Ctrl+H`), selection, rename, copy/cut/delete, drag-and-drop, preview/Quick Look, and per-pane split-view isolation.

---

## 2. Architecture Overview

### 2.1 Crate Boundaries

| Crate | New / Updated Modules | Responsibility |
| --- | --- | --- |
| `arke-core` | `subfolders.rs` (new), `entry.rs`, `sort.rs`, `filter.rs`, `lib.rs` | Background streaming BFS subfolder scanner (`SubfolderService`), background incremental sorted merge (`SortSpec::merged`), leaf-name collation/bucketing/filtering for nested `Entry`s. |
| `arke-app` | `explorer/footer.rs`, `explorer/status_chip.rs`, `explorer/sort_filter.rs`, `explorer/view/list.rs`, `explorer/view/decor.rs`, `explorer/view/context_bar.rs`, `explorer/events.rs`, `explorer/navigation.rs`, `explorer/tree.rs`, `explorer/selection.rs`, `explorer.rs`, `commands.rs`, `locales/{browse,workspace}.yml` | Per-pane `PaneFilter` + `Subfolders` state, event handling, unified visibility pipeline, bottom-left footer rendering, inline `› subpath` row crumbs, `ToggleSubfolders` (`Ctrl+E`) & `FocusPaneFilter` commands, full 18-locale translations. |

No changes to `arke-ui` theme tokens or `arke-platform` are needed; all styling uses existing `theme::*` tokens and `Icon::Search` / `Icon::Subfolders` / `Icon::Close` / `Icon::ChevronRight`.

---

## 3. Core Subsystem: `arke_core::subfolders`

### 3.1 Representation of Flattened Subfolder Entries
Following the exact relative-path convention already proven in `arke_core::tree` and `Explorer`:
- Direct children of the root folder keep their plain `Entry` (e.g., `name = "README.md"`).
- Nested items from subfolders have:
  - `entry.name = Arc::from(format!("{prefix}{leaf}"))` using `arke_core::tree::SEP` (e.g., `"tmp\\pids\\server.pid"`),
  - `entry.sort_key = lowercase(&entry.name)`,
  - `entry.shown = None` (preserving `shown` exclusively for `desktop.ini` localized folder names).
- Because `entry.name` is the path relative to `model.path`:
  - Names remain globally unique across subfolders (two `master` files in different `.git\refs\*` folders have distinct keys for `Selection`, cursor, rename, cut/copy marks, and previews).
  - `model.path.join(&*entry.name)` resolves to the exact full path everywhere in `Explorer` (open, rename, delete, copy/cut, properties, drag-and-drop, Quick Look, preview, thumbnails).
  - `arke_core::tree::leaf(&entry.name)` extracts the display filename (`server.pid`).
  - `arke_core::tree::parent(&entry.name)` extracts the relative parent directory (`Some("tmp\\pids")`, or `None` for direct children).

### 3.2 Leaf-Aware Sort, Group, and Filter Rules
To ensure flattened subfolder items sort, group, and filter like FilePilot while keeping total deterministic ordering:
- **Collation & Name Sort (`entry.rs`, `sort.rs`):**
  - `Entry::collation()` and `Entry::shown_key()` sort by `tree::leaf(...)` (a zero-cost no-op for flat folder items without `SEP`).
  - `name_cmp(a, b)` already breaks ties with `a.name.cmp(&b.name)`, guaranteeing a strict total order even when two nested items share the same leaf filename.
  - `GroupKey::rank` for `SortColumn::Name` buckets by `name_bucket(tree::leaf(e.shown_name()))`.
- **Filtering (`filter.rs`):**
  - `entry_accepted(query, entry)` passes `tree::leaf(&entry.name)` to `query.accepts(...)` so `ext:`, `type:`, and globs inspect the filename rather than dots in ancestor folder names (e.g., `.git\HEAD`).
  - `filter_by_query` matches against `tree::leaf(entry.shown_name())` for normal queries, and against `&*entry.name` (relative path) when the query text contains `\` or `/`, matching `SearchService` semantics.

### 3.3 `SubfolderService` Streaming Pipeline
```
UI thread (Explorer)                    Coordinator thread ("subfolders")             Walker / Listers
────────────────────                    ─────────────────────────────────             ────────────────
start(root, show_hidden, sort,          Cancels prior walk, seeds sorted Vec          Spawns BFS listers
      root_items) ───────────────────►  from root_items (0-ms root reuse) ──────────► (1 local, 8 network)
                                                  ▲                                         │
                                                  │ Vec<Entry> batch                        │
                                                  └─────────────────────────────────────────┘
                                        Sorts batch & merges via SortSpec::merged
                                        off UI thread; throttles snapshots (~60ms
                                        or >= 2,000 items, immediate on Done)
                                                  │
AppEvent::Subfolders(Snapshot) ◄──────────────────┘
  O(1) Arc<Vec<Entry>> swap + ensure_filtered + cx.notify()
```

Key guarantees:
- **Zero UI-thread I/O or sorting:** All directory reads, batch sorting, incremental `SortSpec::merged`, and full re-sorts (`set_sort`) run off the UI thread.
- **Instant frame-0 display:** Root items are seeded from `model.entries` (filtered by `show_hidden`) so toggling ON never flashes empty and never re-reads the root directory from disk.
- **Cycle & NAS protection:** Enters only real `EntryKind::Dir` (never `EntryKind::Link { is_dir: true }` symlinks/junctions) and skips NAS snapshot/recycle directories (`crate::index::is_skipped_dir`), unless rooted inside one.
- **Hidden-item rules:** Respects `Entry::concealed(show_hidden)`. When `show_hidden == false`, hidden directories are neither emitted nor traversed. When `show_hidden == true`, hidden directories are traversed and their relative paths are recorded in `hidden_ancestors: Arc<HashSet<Arc<str>>>` so descendant rows render dimmed without mutating real `entry.attributes`.
- **Bounded memory & fast cancel:** Soft entry cap (`MAX_SUBFOLDER_ENTRIES = 200_000`, marking `truncated = true`) prevents OOM on huge trees like `C:\`. `cancel: Arc<AtomicBool>` stops traversal immediately on toggle OFF, folder navigation, tab close, or `Drop`.
- **Stale generation guard:** Every `start`/`stop` increments `generation: Gen`; every snapshot increments `version: u64`. Stale snapshots are dropped in O(1).
- **Live mutations:** `remove_paths` / `remove_rel_prefix` removes deleted/moved items immediately from the active snapshot; `NavKind::Refresh` (F5) and `ToggleHidden` restart the scan cleanly when Subfolders is active.

---

## 4. App Integration & Shared Visibility Pipeline

### 4.1 Unified `Explorer` Data Flow
In folder mode (`!self.search.mode`):
1. **`source_entries()` & `source_key()`**:
   - Returns `(subfolders.generation, subfolders.version, &subfolders.entries)` when Subfolders mode is active and has a snapshot for the current folder.
   - Otherwise returns `(model.generation, model.version, &model.entries)`.
2. **`base_view()`**:
   - If text/facet filtering is active (top-bar `Here` query **or** bottom-left `pane_filter` text): returns `shown_filter().entries`.
   - Else if `footer.both_on() && !subfolders_active()` and `tree_view()` is active: returns `tree_view()`.
   - Else: returns `source_entries()`.
3. **`view()`**:
   - Applies `footer.filter_cached(source_gen, source_version, &base_view)` for `(show_folders, show_files)`.

### 4.2 Interaction Matrix with Existing Systems

| Subsystem | Behavior when Pane Filter and/or Toggle Subfolders is active |
| --- | --- |
| **Selection & Visibility Invariant** | `has_list_filter()` includes `pane_filter_active()`. `after_visibility_changed`, `drop_filtered_out`, and `cancel_hidden_rename` run on every filter change and streaming batch (guarded by `text_filter_stale()`). Hidden items can never stay selected, actively renamed, or armed for delayed rename. |
| **Footer Folders/Files Toggles (#377)** | `category_counts()` reads `base_view()`, showing live pre-toggle folder/file counts across root + scanned subfolders. Toggling categories filters the displayed list with zero extra I/O. |
| **Sorting & Grouping** | `set_sort` / `apply_sort` forwards `list_sort()` to `SubfolderService::set_sort(...)` when Subfolders is ON; background re-sort emits a fresh snapshot. Grouping works over flattened items using leaf names/dates/sizes. |
| **Details Expandable Tree** | `tree_active()` returns `false` while `subfolders_active()` or `pane_filter_active()` is true, preventing any desync with `tree_flat()`. |
| **View Modes (Details/List/Icons/Photos/Columns)** | All view modes read `view()` and work seamlessly. Details and List rows render inline `› <relative parent>` crumbs after the leaf filename for nested entries. |
| **Top-Bar Search (`Ctrl+F` / `Ctrl+Shift+F` / `Ctrl+K`)** | Top-bar search remains 100% intact. Entering `search.mode` (`Subfolders` / `This PC` / `Shelf`) cleanly stops pane `subfolders` scanning and hides `pane-filter-group` (just as `footer-view-mode` hides in `search.mode`). Top-bar `Here` query and bottom-left `pane_filter` compose cleanly via intersection if both are non-empty. |
| **Navigation & Refresh** | Navigating to a new folder resets `pane_filter` and turns `subfolders` OFF (stopping any in-flight scan). `NavKind::Refresh` (F5) and `ToggleHidden` keep `subfolders` ON and restart the scan with updated options. |
| **Settings `status_chip = false`** | Turning off the status row clears `pane_filter`, turns `subfolders` OFF, restores category toggles, and closes the view-mode flyout so nothing is stranded hidden. |
| **Split View** | Each `Explorer` pane owns its own `PaneFooter` (`filter_input`, `filter_text`, `subfolders` toggle & `SubfolderService`). Both panes operate completely independently. |
| **Keyboard & Commands** | `ToggleSubfolders` (`id: "toggle_subfolders"`, default `ctrl-e`, `Explorer` context) and `FocusPaneFilter` (`id: "focus_pane_filter"`, unbound default, customizable) registered in `commands.rs`, Command Palette, and Shortcuts settings. Tooltips format shortcuts dynamically via `commands::with_key`. |
| **A11y & Screen Readers** | Filter input exposes `Role::TextInput` with localized placeholder/label; Toggle Subfolders exposes `Role::Button`, `aria_toggled`, `aria_keyshortcuts`, and `a11y_on_click`; subfolder rows announce their relative parent folder in `item_a11y_label`. |

---

## 5. UI Layout in `status-row`

```
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ [ 🔍 Filter 303 items…  × ] [ ⊞ ]   303 items · Scanning…   1 selected · 12 B   [📁 18] [📄 285] [≡ Details ▾] │
└────────────────────────────────────────────────────────────────────────────────────────┘
  └────── pane-filter-group ──────┘   └────── status info / selection ────────┘   └─── pane-footer-controls ───┘
```

- Stays within `status-row`'s existing thin `h(theme::s_24())` height (`pane-filter-box` and `footer-toggle-subfolders` match `h(theme::s_20())` + `fs_12()` of the trailing footer controls).
- Responsive width for `pane-filter-group`: full compact width (`width_for_text(200.)`) on regular panes, smoothly tightening (`width_for_text(136.)`) on narrow/split panes so `status-row-info` and `pane-footer-controls` never clip or overlap.
- All colors, spacing, radii, and typography come strictly from `arke_ui::theme`; all UI strings come from `crates/app/locales/{browse,workspace}.yml` across all 18 locales.

---

## 6. Verification Plan

1. **Core unit tests (`arke-core`):**
   - Streaming BFS traversal with nested folders, batch delivery, `Done` event, cancellation, stale generation filtering, symlink cycle avoidance, hidden-dir pruning vs `show_hidden` ancestor dimming, `set_sort` re-sorting, `MAX_SUBFOLDER_ENTRIES` truncation cap, and leaf-name sorting/filtering (`ext:`, globs, path queries).
2. **Headless GPUI integration tests (`crates/app/src/tests/pane_filter.rs`):**
   - Bottom-left filter live-filters current folder, clear button & Escape clear, `Down` focuses list, `Enter` opens item, placeholder shows live total count.
   - Toggle Subfolders via button click and `Ctrl+E`: dynamically streams nested items into the current pane, updates placeholder count and footer category counts, renders inline `› parent` crumbs, turns off cleanly with cancellation.
   - Full composition: pane filter + Toggle Subfolders + Folders/Files category toggles + sorting + hidden-item toggle + Details/Icons/List view modes + inline rename/delete visibility invariant.
   - Split-view per-pane isolation (filter + subfolders independent between left and right panes).
   - Navigation resets filter & subfolders; Refresh & ToggleHidden keep subfolders active and rescan; disabling `status_chip` clears filter & stops subfolders; narrow window layout fits without overlap or clipping; `search.mode` hides `pane-filter-group` cleanly.
3. **Regression & Quality Gates:**
   - `cargo test -p arke-core`
   - `cargo test-fast pane_filter`, `pane_footer`, `status_chip`, `source_checks`, `tests_commands`, `a11y_tree`, `keyboard_reach`, `top_bar`
   - `cargo fmt --all -- --check`
   - `cargo lint` (`clippy --workspace --all-targets -- -D warnings`)
   - `cargo dev-build` (and Windows smoke verification)

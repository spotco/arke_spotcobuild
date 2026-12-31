// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Pane footer controls (#377, #381):
//! - Leading bottom-left live **Current Filter** box (`pane-filter-box`) with dynamic item-count
//!   placeholder and adjacent **Toggle Subfolders** (`Ctrl+E`) button (`footer-toggle-subfolders`)
//!   backed by `arke_core::SubfolderService` for responsive dynamic streaming.
//! - Trailing per-pane folder and file visibility toggles with eligible item counts, and an
//!   upward view-mode flyout anchored to the trailing edge of the pane status row.
//!
//! - Category toggles (`show_folders`, `show_files`), pane filter text, and subfolder flattening
//!   belong to each `Explorer` pane (per-pane isolated in split view) and compose with existing
//!   top-bar text/facet filtering, search results, hidden/system visibility rules, and sorting.
//! - Counts always show eligible folders and files from the already-loaded listing *before*
//!   applying these two toggles, so turning a category off still shows how many items turning it
//!   back on will reveal.
//! - The view-mode trigger shows the active view mode and opens an upward flyout anchored above
//!   it offering Arke's existing view modes (Details, List, Columns, Photos, and Icons size
//!   variants) via Arke's existing view commands.

use std::borrow::Cow;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arke_core::format::format_count;
use arke_core::{Entry, Gen, SearchResults, SortSpec, SubfolderService, SubfolderSnapshot};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable as _, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Window, anchored, deferred, div, point, prelude::*, px,
    svg,
};
use rust_i18n::t;

use super::{
    ApplyPaneFilter, CycleFolderSortOrder, Explorer, FocusPaneFilter, FocusPaneSubfolders,
    IconSize, ToggleKeepPaneFilter, ToggleShowFiles, ToggleShowFolders, ToggleSubfolders,
    ToggleViewMenu, ViewColumns, ViewDetails, ViewIcons, ViewIconsExtraLarge, ViewIconsMedium,
    ViewIconsSmall, ViewList, ViewMode, ViewPhotos, same_folder,
};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::components::{Button, ButtonVariant, MenuRow};
use crate::settings::FolderOrder;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, UiFont as _};

/// High-bit tag distinguishing `SubfolderService` generations from `DirModel` generations in
/// shared caches (`CategoryCache`, `FilterKey`).
const SUBFOLDERS_GEN_BIT: Gen = 1 << 63;

/// Width of the bottom-left pane filter input at regular pane widths.
fn pane_filter_w() -> Pixels {
    theme::width_for_text(176.)
}

/// Narrower width of the bottom-left pane filter input in narrow or split panes.
fn pane_filter_compact_w() -> Pixels {
    theme::width_for_text(84.)
}

/// Minimal width of the bottom-left pane filter input when active/focused in ultra-narrow panes.
fn pane_filter_ultra_compact_w() -> Pixels {
    theme::width_for_text(36.)
}

/// Width of the upward view-mode flyout menu (fits `"Extra large icons"` + `"Ctrl+Shift+1"`).
fn flyout_w() -> Pixels {
    theme::width_for_text(280.)
}

/// Pane width below which the footer view-mode trigger hides its text label and the pane filter
/// input tightens to stay compact in narrow or split panes.
fn compact_trigger_w() -> Pixels {
    theme::width_for_text(440.)
}

/// Pane width below which the footer switches to ultra-compact padding and filter width so
/// trailing ratio counts and controls stay inside the row.
fn ultra_compact_w() -> Pixels {
    theme::width_for_text(300.)
}

/// Choices listed in the upward view-mode flyout, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewChoice {
    Details,
    List,
    Columns,
    Photos,
    IconsSmall,
    IconsMedium,
    IconsLarge,
    IconsExtraLarge,
}

const VIEW_CHOICES: [ViewChoice; 8] = [
    ViewChoice::Details,
    ViewChoice::List,
    ViewChoice::Columns,
    ViewChoice::Photos,
    ViewChoice::IconsSmall,
    ViewChoice::IconsMedium,
    ViewChoice::IconsLarge,
    ViewChoice::IconsExtraLarge,
];

impl ViewChoice {
    const fn id(self) -> &'static str {
        match self {
            Self::Details => "footer-view-details",
            Self::List => "footer-view-list",
            Self::Columns => "footer-view-columns",
            Self::Photos => "footer-view-photos",
            Self::IconsSmall => "footer-view-icons-small",
            Self::IconsMedium => "footer-view-icons-medium",
            Self::IconsLarge => "footer-view-icons-large",
            Self::IconsExtraLarge => "footer-view-icons-xl",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::Details => Icon::ViewList,
            Self::List => Icon::ViewFlow,
            Self::Columns => Icon::ViewColumns,
            Self::Photos => Icon::ViewPhotos,
            Self::IconsSmall | Self::IconsMedium | Self::IconsLarge | Self::IconsExtraLarge => {
                Icon::ViewGrid
            }
        }
    }

    fn label(self) -> Cow<'static, str> {
        match self {
            Self::Details => t!("menu.view_details"),
            Self::List => t!("view.list"),
            Self::Columns => t!("settings.view_columns"),
            Self::Photos => t!("view.photos"),
            Self::IconsSmall => t!("menu.view_icons_small"),
            Self::IconsMedium => t!("menu.view_icons_medium"),
            Self::IconsLarge => t!("menu.view_icons"),
            Self::IconsExtraLarge => t!("menu.view_icons_xl"),
        }
    }

    fn shortcut(self, cx: &App) -> Option<String> {
        let id = match self {
            Self::Details => "view_details",
            Self::List => "view_list",
            Self::Columns => return None,
            Self::Photos => "view_photos",
            Self::IconsSmall => "view_icons_small",
            Self::IconsMedium => "view_icons_medium",
            Self::IconsLarge => "view_icons",
            Self::IconsExtraLarge => "view_icons_extra_large",
        };
        crate::commands::key_now(id, cx)
    }

    const fn is_active(self, mode: ViewMode, icon_size: IconSize) -> bool {
        match self {
            Self::Details => matches!(mode, ViewMode::Details),
            Self::List => matches!(mode, ViewMode::List),
            Self::Columns => matches!(mode, ViewMode::Columns),
            Self::Photos => matches!(mode, ViewMode::Photos),
            Self::IconsSmall => {
                matches!(mode, ViewMode::Icons) && matches!(icon_size, IconSize::SMALL)
            }
            Self::IconsMedium => {
                matches!(mode, ViewMode::Icons) && matches!(icon_size, IconSize::MEDIUM)
            }
            Self::IconsLarge => {
                matches!(mode, ViewMode::Icons) && matches!(icon_size, IconSize::LARGE)
            }
            Self::IconsExtraLarge => {
                matches!(mode, ViewMode::Icons) && matches!(icon_size, IconSize::EXTRA_LARGE)
            }
        }
    }

    /// Starts the icon-size group with a separator above it.
    const fn starts_group(self) -> bool {
        matches!(self, Self::IconsSmall)
    }

    /// Initial keyboard highlight index for `(mode, icon_size)`: matches the active preset, or
    /// the nearest `Icons*` preset when Icons view uses an intermediate slider/zoom size.
    fn initial_index(mode: ViewMode, icon_size: IconSize) -> usize {
        if let Some(ix) = VIEW_CHOICES
            .iter()
            .position(|c| c.is_active(mode, icon_size))
        {
            return ix;
        }
        if matches!(mode, ViewMode::Icons) {
            let presets = [
                (Self::IconsSmall, IconSize::SMALL),
                (Self::IconsMedium, IconSize::MEDIUM),
                (Self::IconsLarge, IconSize::LARGE),
                (Self::IconsExtraLarge, IconSize::EXTRA_LARGE),
            ];
            let nearest = presets
                .into_iter()
                .min_by(|(_, a), (_, b)| {
                    (icon_size.fraction() - a.fraction())
                        .abs()
                        .total_cmp(&(icon_size.fraction() - b.fraction()).abs())
                })
                .map_or(Self::IconsLarge, |(choice, _)| choice);
            return VIEW_CHOICES.iter().position(|&c| c == nearest).unwrap_or(0);
        }
        0
    }
}

/// Cached result of filtering a base listing by `(show_folders, show_files)`.
struct CategoryCache {
    list: super::groups::ListOf,
    key: (Gen, u64, bool, bool),
    entries: Arc<Vec<Entry>>,
}

/// Per-pane footer state: bottom-left live filter + dynamic subfolder toggle, folder/file
/// visibility toggles, cached filtered list, and the upward view-mode flyout.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent folder/file/subfolders toggles and flyout open/keyboard flags"
)]
pub(crate) struct PaneFooter {
    pub(crate) filter_input: Entity<TextInput>,
    pub(crate) filter_text: String,
    /// Last filter text explicitly applied to the folder (`Shift+Enter` / Apply button), so
    /// reverting edits while focused restores it rather than clearing the applied filter.
    pub(crate) applied_filter: String,
    /// When `true`, navigating to another folder retains `filter_text` instead of resetting it.
    pub(crate) keep_filter_on_nav: bool,
    placeholder_for: Option<(String, Option<usize>, bool)>,
    pub(crate) subfolders_on: bool,
    pub(crate) subfolders_service: SubfolderService,
    pub(crate) subfolders_snapshot: Option<SubfolderSnapshot>,
    pub(crate) show_folders: bool,
    pub(crate) show_files: bool,
    /// Pane-level folder sort order set via `CycleFolderSortOrder` (`footer-folder-order` /
    /// `Ctrl+Alt+Shift+I`). Persists across folder navigation on this pane without modifying
    /// per-folder `FolderViewStore`.
    pub(crate) folder_order_override: Option<FolderOrder>,
    cache: RefCell<Option<CategoryCache>>,
    pub(crate) view_menu_open: bool,
    view_menu_closing: Option<crate::motion::Leaving<()>>,
    pub(super) view_menu_focus: FocusHandle,
    view_menu_at: usize,
    view_menu_keyboard: bool,
    /// Detached focus handle from a hidden rename input closed without a `Window`; restored to
    /// `list_focus` on the next render if it still holds window focus.
    pub(super) dropped_focus: Option<FocusHandle>,
}

impl PaneFooter {
    pub(super) fn new(
        filter_input: Entity<TextInput>,
        subfolders_service: SubfolderService,
        cx: &mut Context<Explorer>,
    ) -> Self {
        Self {
            filter_input,
            filter_text: String::new(),
            applied_filter: String::new(),
            keep_filter_on_nav: false,
            placeholder_for: None,
            subfolders_on: false,
            subfolders_service,
            subfolders_snapshot: None,
            show_folders: true,
            show_files: true,
            folder_order_override: None,
            cache: RefCell::new(None),
            view_menu_open: false,
            view_menu_closing: None,
            view_menu_focus: cx.focus_handle(),
            view_menu_at: 0,
            view_menu_keyboard: false,
            dropped_focus: None,
        }
    }

    pub(crate) const fn both_on(&self) -> bool {
        self.show_folders && self.show_files
    }

    pub(crate) const fn any_off(&self) -> bool {
        !self.both_on()
    }

    pub(crate) const fn allows(&self, is_dir: bool) -> bool {
        if is_dir {
            self.show_folders
        } else {
            self.show_files
        }
    }

    /// Filters `base` by `(show_folders, show_files)`, reusing the cached `Arc` across frames
    /// until the underlying listing or toggle state changes.
    pub(super) fn filter_cached(
        &self,
        generation: Gen,
        version: u64,
        base: &Arc<Vec<Entry>>,
    ) -> Arc<Vec<Entry>> {
        if self.both_on() {
            return Arc::clone(base);
        }
        let key = (generation, version, self.show_folders, self.show_files);
        if let Some(cached) = self
            .cache
            .borrow()
            .as_ref()
            .filter(|c| c.key == key && c.list.is(base))
        {
            return Arc::clone(&cached.entries);
        }
        let entries: Vec<Entry> = base
            .iter()
            .filter(|e| self.allows(e.is_dir_like()))
            .cloned()
            .collect();
        let entries = Arc::new(entries);
        *self.cache.borrow_mut() = Some(CategoryCache {
            list: super::groups::ListOf::new(base),
            key,
            entries: Arc::clone(&entries),
        });
        entries
    }
}

/// Filters search results by `(show_folders, show_files)`, keeping `similar` and `matched`
/// consistent with the visible hits.
pub(super) fn filter_search_results(
    mut results: SearchResults,
    show_folders: bool,
    show_files: bool,
) -> SearchResults {
    if show_folders && show_files {
        return results;
    }
    let keep = |hit: &arke_core::SearchHit| {
        if hit.entry.is_dir_like() {
            show_folders
        } else {
            show_files
        }
    };
    let split = results.hits.len().saturating_sub(results.similar);
    results.similar = results.hits[split..].iter().filter(|h| keep(h)).count();
    let kept: Vec<_> = results.hits.iter().filter(|h| keep(h)).cloned().collect();
    let total = results.hits.len();
    let dropped = total - kept.len();
    if kept.is_empty() {
        results.matched = 0;
    } else if (results.matched as usize) <= total {
        results.matched = results
            .matched
            .saturating_sub(u32::try_from(dropped).unwrap_or(u32::MAX));
    } else {
        results.matched = u32::try_from(kept.len()).unwrap_or(u32::MAX);
    }
    results.hits = Arc::new(kept);
    results
}

const fn active_view_icon(mode: ViewMode) -> Icon {
    match mode {
        ViewMode::Details => Icon::ViewList,
        ViewMode::List => Icon::ViewFlow,
        ViewMode::Icons => Icon::ViewGrid,
        ViewMode::Columns => Icon::ViewColumns,
        ViewMode::Photos => Icon::ViewPhotos,
    }
}

fn active_view_label(mode: ViewMode) -> Cow<'static, str> {
    match mode {
        ViewMode::Details => t!("menu.view_details"),
        ViewMode::List => t!("view.list"),
        ViewMode::Icons => t!("view.icons"),
        ViewMode::Columns => t!("settings.view_columns"),
        ViewMode::Photos => t!("view.photos"),
    }
}

impl Explorer {
    // ───────────────────────── Pane filter & Toggle Subfolders ─────────────────────────

    /// Whether the bottom-left pane filter currently holds non-blank filter text.
    pub(crate) fn pane_filter_active(&self) -> bool {
        !self.footer.filter_text.trim().is_empty()
    }

    /// Whether flattened subfolder browsing is currently active in this pane.
    pub(crate) fn subfolders_active(&self) -> bool {
        self.footer.subfolders_on && !self.search.mode && self.model.is_some()
    }

    /// The active subfolder snapshot for the current folder, if one has arrived.
    fn active_subfolders_snapshot(&self) -> Option<&SubfolderSnapshot> {
        if !self.subfolders_active() {
            return None;
        }
        let here = self.current_path()?;
        self.footer
            .subfolders_snapshot
            .as_ref()
            .filter(|snap| same_folder(&snap.root, here))
    }

    /// Whether the background recursive subfolder scanner is currently streaming results.
    pub(crate) fn subfolders_scanning(&self) -> bool {
        self.subfolders_active()
            && self
                .active_subfolders_snapshot()
                .is_none_or(|snap| snap.scanning)
    }

    /// Whether the active subfolder scan hit its entry cap.
    pub(crate) fn subfolders_truncated(&self) -> bool {
        self.active_subfolders_snapshot()
            .is_some_and(|snap| snap.truncated)
    }

    /// Whether `entry` resides inside a hidden ancestor folder of the active subfolder scan, so
    /// it should draw dimmed without altering `entry.attributes`.
    pub(super) fn is_in_hidden_subfolder(&self, entry: &Entry) -> bool {
        let Some(snap) = self.active_subfolders_snapshot() else {
            return false;
        };
        if snap.hidden_ancestors.is_empty() {
            return false;
        }
        arke_core::tree::parent(&entry.name)
            .is_some_and(|parent| snap.hidden_ancestors.contains(parent))
    }

    /// The active source listing for folder mode: flattened subfolders when enabled (and ready),
    /// otherwise the current folder's `DirModel` entries.
    pub(super) fn source_entries(&self) -> Option<Arc<Vec<Entry>>> {
        if let Some(snap) = self.active_subfolders_snapshot() {
            return Some(Arc::clone(&snap.entries));
        }
        self.model.as_ref().map(|m| Arc::clone(&m.entries))
    }

    /// Cache key `(generation, version, sorted_by)` of [`Self::source_entries`].
    pub(super) fn source_key(&self) -> Option<(Gen, u64, SortSpec)> {
        if let Some(snap) = self.active_subfolders_snapshot() {
            return Some((
                snap.generation | SUBFOLDERS_GEN_BIT,
                snap.version,
                snap.sorted_by,
            ));
        }
        self.model
            .as_ref()
            .map(|m| (m.generation, m.version, m.sorted_by))
    }

    /// Action handler for `ToggleSubfolders` (`Ctrl+E`).
    pub(super) fn toggle_subfolders_action(
        &mut self,
        _: &ToggleSubfolders,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_subfolders(cx);
    }

    /// Toggles flattened subfolder listing for this pane only.
    pub(crate) fn toggle_subfolders(&mut self, cx: &mut Context<Self>) {
        if self.search.mode || self.shows_shelf() || self.failed.is_some() || self.model.is_none() {
            return;
        }
        if !self.display.status_chip {
            if self.footer.subfolders_on {
                self.set_subfolders_mode(false, cx);
            }
            return;
        }
        self.set_subfolders_mode(!self.footer.subfolders_on, cx);
    }

    /// Enables or disables flattened subfolder listing in this pane.
    pub(crate) fn set_subfolders_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if on
            && (!self.display.status_chip
                || self.search.mode
                || self.shows_shelf()
                || self.failed.is_some())
        {
            return;
        }
        if self.footer.subfolders_on == on {
            return;
        }
        self.footer.subfolders_on = on;
        if on {
            self.restart_subfolders(true, cx);
        } else {
            self.footer.subfolders_service.stop();
            self.footer.subfolders_snapshot = None;
            self.ensure_filtered(cx);
            self.after_visibility_changed(None, false, cx);
        }
        cx.notify();
    }

    /// Starts (or refreshes) the background subfolder walk for the current folder. When
    /// `reuse_root` is true and the pane's listing is complete, seeds root entries immediately
    /// without re-reading the root directory. When `reuse_root` is false (e.g. `F5` Refresh or
    /// `Ctrl+H`), performs a non-collapsing background refresh so existing rows stay visible
    /// until the fresh scan finishes.
    pub(super) fn restart_subfolders(&mut self, reuse_root: bool, cx: &mut Context<Self>) {
        let Some(root) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        let sort = self.list_sort();
        if reuse_root {
            let root_items = self
                .model
                .as_ref()
                .filter(|m| m.complete && same_folder(&m.path, &root))
                .map(|m| Arc::clone(&m.entries));
            self.footer
                .subfolders_service
                .start(root, self.display.show_hidden, sort, root_items);
        } else {
            self.footer
                .subfolders_service
                .refresh(root, self.display.show_hidden, sort);
        }
        self.ensure_filtered(cx);
        cx.notify();
    }

    /// Forwards the current effective `SortSpec` (including grouping and view-mode adjustments)
    /// to `SubfolderService` when flattened subfolder mode is active.
    pub(super) fn sync_subfolders_sort(&self) {
        if !self.subfolders_active() {
            return;
        }
        let want = self.list_sort();
        if self
            .active_subfolders_snapshot()
            .is_none_or(|snap| snap.sorted_by != want)
        {
            self.footer.subfolders_service.set_sort(want);
        }
    }

    /// Handles a streaming snapshot from `SubfolderService`, dropping stale generations.
    pub(super) fn handle_subfolders(
        &mut self,
        snapshot: SubfolderSnapshot,
        cx: &mut Context<Self>,
    ) {
        if !self.footer.subfolders_on
            || self.search.mode
            || snapshot.generation != self.footer.subfolders_service.current_gen()
            || !self
                .current_path()
                .is_some_and(|here| same_folder(here, &snapshot.root))
        {
            return;
        }
        self.footer.subfolders_snapshot = Some(snapshot);
        self.ensure_filtered(cx);
        self.try_reselect_after_delete();
        self.after_visibility_changed(None, false, cx);
        cx.notify();
    }

    /// Patches a root folder watcher delta into the active subfolder snapshot without collapsing
    /// nested rows or dropping nested selection.
    pub(super) fn apply_subfolders_root_delta(&mut self, delta: arke_core::Delta) {
        if delta.is_empty() || !self.subfolders_active() {
            return;
        }
        let Some(root) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        self.footer
            .subfolders_service
            .apply_root_delta(root, self.display.show_hidden, delta);
    }

    /// Immediately updates renamed files/folders (and any nested descendants) in the active
    /// subfolder snapshot.
    pub(super) fn apply_subfolders_renames(&mut self, renames: &[(PathBuf, PathBuf)]) {
        if renames.is_empty() || !self.subfolders_active() {
            return;
        }
        self.footer
            .subfolders_service
            .apply_renames(renames.to_vec());
    }

    /// Triggers a targeted non-collapsing refresh of affected directories inside the current
    /// folder after a nested file operation (copy, move, paste, create, drop, undo, redo).
    pub(super) fn refresh_subfolders_dirs(&mut self, dirs: &[PathBuf]) {
        if dirs.is_empty() || !self.subfolders_active() {
            return;
        }
        let Some(root) = self.current_path().map(Path::to_path_buf) else {
            return;
        };
        let relevant: Vec<PathBuf> = dirs
            .iter()
            .filter(|d| arke_core::path::is_within(d, &root))
            .cloned()
            .collect();
        if relevant.is_empty() {
            return;
        }
        self.footer
            .subfolders_service
            .refresh_dirs(root, self.display.show_hidden, relevant);
    }

    /// If subfolder mode is active and `dir` is strictly inside the current folder, returns its
    /// relative path prefix joined with `arke_core::tree::SEP`.
    pub(super) fn subfolders_nested_prefix(&self, dir: &Path) -> Option<String> {
        if !self.subfolders_active() {
            return None;
        }
        let root = self.current_path()?;
        if !arke_core::path::is_within(dir, root) || same_folder(dir, root) {
            return None;
        }
        let root_comps = root.components().count();
        let parts: Vec<String> = dir
            .components()
            .skip(root_comps)
            .filter_map(|c| match c {
                std::path::Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join(&arke_core::tree::SEP.to_string()))
    }

    /// Immediately removes deleted or moved paths from the active subfolder snapshot.
    pub(super) fn forget_subfolders_paths(&mut self, removed: &[PathBuf]) {
        if removed.is_empty() || !self.footer.subfolders_on {
            return;
        }
        self.footer
            .subfolders_service
            .remove_paths(removed.to_vec());
    }

    /// Whether the bottom-left pane filter input is currently rendered in this pane.
    pub(crate) fn pane_filter_shown(&self) -> bool {
        if !self.display.status_chip || self.search.mode || self.failed.is_some() {
            return false;
        }
        let blank_disc =
            self.blank_disc.is_some() && self.base_view().is_none_or(|entries| entries.is_empty());
        !blank_disc
    }

    /// Whether a failed page or empty blank disc suppresses the bottom-left pane filter.
    fn pane_filter_blocked(&self) -> bool {
        if self.failed.is_some() {
            return true;
        }
        !self.search.mode
            && self.blank_disc.is_some()
            && self.base_view().is_none_or(|entries| entries.is_empty())
    }

    /// Whether the folder pane's search stop / `Region::Search` is reachable right now (either
    /// the bottom pane filter is rendered, or `status_chip` is off / `search.mode` is active and
    /// the pane isn't blocked by a failed page or blank disc).
    pub(crate) fn search_region_available(&self) -> bool {
        self.pane_filter_shown()
            || ((!self.display.status_chip || self.search.mode) && !self.pane_filter_blocked())
    }

    /// Action handler for `FocusPaneFilter` (`Ctrl+F`). Falls back to the search popup when the
    /// bottom status bar (`status_chip`) is hidden.
    pub(crate) fn focus_pane_filter(
        &mut self,
        _: &FocusPaneFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_filter_blocked() {
            return;
        }
        if !self.display.status_chip {
            self.focus_filter(&super::FocusFilter, window, cx);
            return;
        }
        self.close_search_popup(cx);
        if self.search.mode || !self.query.is_empty() || !self.filter_terms.is_empty() {
            self.reset_filter(cx);
        }
        self.close_footer_view_menu(None, cx);
        self.footer
            .filter_input
            .update(cx, TextInput::select_all_text);
        let focus = self.footer.filter_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Action handler for `FocusPaneSubfolders` (`Ctrl+Shift+F`): always turns subfolders on
    /// (never toggles off) and focuses the bottom-left pane filter input. Falls back to the
    /// search popup in `Subfolders` scope when the bottom status bar (`status_chip`) is hidden.
    pub(crate) fn focus_pane_subfolders(
        &mut self,
        _: &FocusPaneSubfolders,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_filter_blocked() {
            return;
        }
        if self.panel.popup_open || !self.display.status_chip {
            self.focus_search(&super::FocusSearch, window, cx);
            return;
        }
        self.close_search_popup(cx);
        if self.search.mode || !self.query.is_empty() || !self.filter_terms.is_empty() {
            self.reset_filter(cx);
        }
        self.close_footer_view_menu(None, cx);
        if !self.shows_shelf() && self.failed.is_none() && self.model.is_some() {
            self.set_subfolders_mode(true, cx);
        }
        self.footer
            .filter_input
            .update(cx, TextInput::select_all_text);
        let focus = self.footer.filter_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Clears the bottom-left pane filter input and recomputes visible entries.
    pub(crate) fn clear_pane_filter(&mut self, cx: &mut Context<Self>) {
        let had = !self.footer.filter_text.is_empty()
            || !self.footer.applied_filter.is_empty()
            || !self.footer.filter_input.read(cx).text().is_empty();
        if !had {
            return;
        }
        self.footer.filter_text.clear();
        self.footer.applied_filter.clear();
        self.footer
            .filter_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.similar.unfocus();
        self.ensure_filtered(cx);
        self.after_visibility_changed(None, false, cx);
        cx.notify();
    }

    /// Toggles whether navigating to another folder keeps or resets the bottom-left pane filter.
    pub(crate) fn toggle_keep_filter_on_nav(&mut self, cx: &mut Context<Self>) {
        self.footer.keep_filter_on_nav = !self.footer.keep_filter_on_nav;
        cx.notify();
    }

    /// Commits the current pane filter to the folder and returns focus to the file list while
    /// keeping the filter active (`Shift+Enter` or Apply button).
    pub(crate) fn apply_pane_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.footer
            .applied_filter
            .clone_from(&self.footer.filter_text);
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// Action handler for `ApplyPaneFilter` (`Shift+Enter` inside `PaneFilter`).
    pub(super) fn apply_pane_filter_action(
        &mut self,
        _: &ApplyPaneFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_pane_filter(window, cx);
    }

    /// Opens/activates the selected/cursor item (or first visible match) from the pane filter bar.
    pub(crate) fn activate_pane_filter_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.similar_focused() {
            self.toggle_similar(cx);
            return;
        }
        // Empty pane filter: return focus to the list without launching row 0.
        if !self.pane_filter_active() {
            window.focus(&self.list_focus, cx);
            cx.notify();
            return;
        }
        // Large folder async filter still computing: do not open a stale row from the old view.
        if self.text_filter_stale() {
            return;
        }
        let ix = self.cursor.unwrap_or(0);
        window.focus(&self.list_focus, cx);
        if ix < self.list_len() {
            self.open_index(ix, cx);
        }
    }

    /// Reverts uncommitted edits in the pane filter back to the last applied filter (or clears it
    /// if none was applied) and returns keyboard focus to the file list.
    pub(crate) fn revert_pane_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.footer.applied_filter.is_empty()
            || self.footer.applied_filter == self.footer.filter_text
        {
            self.clear_pane_filter(cx);
        } else {
            let applied = self.footer.applied_filter.clone();
            self.footer.filter_text.clone_from(&applied);
            self.footer
                .filter_input
                .update(cx, |input, cx| input.set_text(applied, cx));
            self.similar.unfocus();
            self.ensure_filtered(cx);
            self.after_visibility_changed(Some(window), false, cx);
        }
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// Action handler for `CycleFolderSortOrder`.
    pub(super) fn cycle_folder_sort_order_action(
        &mut self,
        _: &CycleFolderSortOrder,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.mode || self.failed.is_some() {
            return;
        }
        self.cycle_folder_sort_order(cx);
    }

    /// Cycles folder placement for this pane: Folders first -> Files first -> Mixed -> Folders first.
    /// Kept at the pane level across folder navigation without writing to per-folder view memory.
    pub(crate) fn cycle_folder_sort_order(&mut self, cx: &mut Context<Self>) {
        let next = match self.folder_order() {
            FolderOrder::First | FolderOrder::AlwaysFirst => FolderOrder::FilesFirst,
            FolderOrder::FilesFirst => FolderOrder::Mixed,
            FolderOrder::Mixed => FolderOrder::AlwaysFirst,
        };
        self.footer.folder_order_override = Some(next);
        let sort = next.apply(self.sort);
        if sort != self.sort {
            self.apply_sort(sort, cx);
        } else {
            cx.notify();
        }
    }

    /// Handles edits, Enter, and Escape from the bottom-left pane filter input.
    pub(super) fn on_pane_filter_event(
        &mut self,
        _: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Changed => {
                let text = self.footer.filter_input.read(cx).text().to_owned();
                if text != self.footer.filter_text {
                    self.footer.filter_text = text;
                    self.similar.unfocus();
                    self.ensure_filtered(cx);
                    self.after_visibility_changed(Some(window), false, cx);
                    self.scroll_to_top();
                    cx.notify();
                }
            }
            InputEvent::Confirm => {
                self.activate_pane_filter_selection(window, cx);
            }
            InputEvent::Cancel => {
                if self.close_footer_view_menu(Some(window), cx) {
                    return;
                }
                self.revert_pane_filter(window, cx);
            }
        }
    }

    /// Resets the cached pane filter placeholder after a language switch.
    pub(super) fn refresh_pane_filter_placeholder(&mut self, locale: &str, cx: &mut Context<Self>) {
        self.footer.placeholder_for = None;
        self.sync_pane_filter_placeholder(locale, self.footer_compact(), cx);
    }

    /// Keeps the bottom-left filter placeholder synchronized with the live source item count
    /// (e.g. `"Filter 16 items"` -> `"Filter 303 items"` as subfolders stream in). Uses the short
    /// `"Filter"` label when `short` is true (narrow unfocused compact box) so it never clips.
    fn sync_pane_filter_placeholder(&mut self, locale: &str, short: bool, cx: &mut Context<Self>) {
        let count = self
            .source_entries()
            .filter(|_| !self.show_loading)
            .map(|e| e.len());
        if self
            .footer
            .placeholder_for
            .as_ref()
            .is_some_and(|(loc, prev, was_short)| {
                loc == locale && *prev == count && *was_short == short
            })
        {
            return;
        }
        let text = match count {
            Some(n) if !short => tn!("footer.filter_placeholder", n, locale = locale).into_owned(),
            _ => t!("footer.filter_empty", locale = locale).into_owned(),
        };
        self.footer
            .filter_input
            .update(cx, |input, cx| input.set_placeholder(text, cx));
        self.footer.placeholder_for = Some((locale.to_owned(), count, short));
    }

    /// Effective width available to the pane's status row (list column width when measured,
    /// otherwise full paper width).
    fn footer_available_width(&self) -> Pixels {
        if self.measured.pane_width > px(0.) {
            self.measured.pane_width
        } else {
            self.measured.paper_width
        }
    }

    /// Whether the pane paper is narrow enough to tighten footer gaps and hide the view label.
    pub(super) fn footer_compact(&self) -> bool {
        let w = self.footer_available_width();
        w > px(0.) && w < compact_trigger_w()
    }

    /// Whether the pane paper is ultra-narrow (e.g., narrow window with sidebar open) and the
    /// footer needs minimal padding/filter width to keep trailing controls inside the row.
    pub(super) fn footer_ultra_compact(&self) -> bool {
        let w = self.footer_available_width();
        w > px(0.) && w < ultra_compact_w()
    }

    /// Whether the bottom-left pane filter bar is currently expanded to fill the full footer
    /// width (focused in a narrow `compact` or `ultra_compact` pane).
    pub(super) fn pane_filter_expanded(&self, window: &Window, cx: &App) -> bool {
        let blank_disc = !self.search.mode
            && self.blank_disc.is_some()
            && self.base_view().is_none_or(|entries| entries.is_empty());
        if self.search.mode || self.failed.is_some() || blank_disc {
            return false;
        }
        (self.footer_compact() || self.footer_ultra_compact())
            && self
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
    }

    /// Renders the bottom-left pane filter input and adjacent Toggle Subfolders control.
    #[expect(
        clippy::too_many_lines,
        reason = "bottom-left pane filter input with clear control and responsive collapse"
    )]
    pub(super) fn render_pane_filter(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.pane_filter_shown() {
            return None;
        }
        let focused = self
            .footer
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let active = self.pane_filter_active();
        let ultra_compact = self.footer_ultra_compact();
        let compact = self.footer_compact();
        let expanded = (compact || ultra_compact) && focused;
        let collapsed = ultra_compact && !focused && !active;
        let locale = rust_i18n::locale().to_string();
        self.sync_pane_filter_placeholder(&locale, (compact || ultra_compact) && !expanded, cx);
        let filter_tip =
            crate::commands::with_key(t!("cmd.focus_pane_filter"), "focus_pane_filter", cx);
        let filter_key = crate::commands::key_now("focus_pane_filter", cx);
        let filter_weak = cx.entity().downgrade();
        let box_w = if collapsed {
            theme::s_20()
        } else if ultra_compact {
            pane_filter_ultra_compact_w()
        } else if compact {
            pane_filter_compact_w()
        } else {
            pane_filter_w()
        };
        let (fill, line) = crate::components::search_field(focused, active);

        let filter_box = div()
            .id("pane-filter-box")
            .debug_selector(|| "pane-filter-box".to_owned())
            .key_context("PaneFilter")
            .on_action(cx.listener(Self::filter_to_list))
            .on_action(cx.listener(Self::apply_pane_filter_action))
            .when(expanded, |d| d.flex_1().min_w_0())
            .when(!expanded, |d| d.w(box_w).flex_none())
            .h(theme::s_20())
            .when(collapsed, gpui::Styled::justify_center)
            .when(!collapsed, |d| {
                d.px(if ultra_compact && !expanded {
                    theme::s_4()
                } else {
                    theme::s_6()
                })
                .gap(if ultra_compact && !expanded {
                    theme::s_2()
                } else {
                    theme::s_4()
                })
            })
            .overflow_hidden()
            .flex()
            .items_center()
            .rounded(theme::r_4())
            .border_1()
            .bg(fill)
            .border_color(line)
            .text_size(theme::fs_12())
            .text_color(theme::text())
            .when(collapsed, |d| {
                d.a11y_button(t!("cmd.focus_pane_filter"))
                    .a11y_on_click(move |window, cx| {
                        let _ = filter_weak.update(cx, |this, cx| {
                            this.focus_pane_filter(&FocusPaneFilter, window, cx);
                        });
                    })
                    .cursor_pointer()
            })
            .when_some(
                filter_key,
                gpui::StatefulInteractiveElement::aria_keyshortcuts,
            )
            .tooltip(crate::workspace::tooltip(filter_tip))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.close_footer_view_menu(None, cx);
                    let focus = this.footer.filter_input.read(cx).focus_handle(cx);
                    if !focus.is_focused(window) {
                        window.focus(&focus, cx);
                    }
                }),
            )
            .child(
                svg()
                    .path(Icon::Search.path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(if active || focused {
                        theme::text_muted()
                    } else {
                        theme::text_subtle()
                    }),
            )
            .when(!collapsed, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(self.footer.filter_input.clone()),
                )
            });

        let subfolders_item = self.render_subfolders_item(cx);
        let show_filter_actions = active && !collapsed;
        let show_edit_actions = show_filter_actions && focused;

        let pin_item = (show_filter_actions && (expanded || !ultra_compact)).then(|| {
            let pinned = self.footer.keep_filter_on_nav;
            let state_tip = if pinned {
                t!("footer.filter_retain")
            } else {
                t!("footer.filter_reset")
            };
            let cmd_tip = crate::commands::with_key(
                t!("cmd.toggle_keep_pane_filter"),
                "toggle_keep_pane_filter",
                cx,
            );
            let tip = format!("{state_tip}\n{cmd_tip}");
            let key_hint = crate::commands::key_now("toggle_keep_pane_filter", cx);
            let weak = cx.entity().downgrade();
            let entity = cx.entity();
            Self::render_filter_action_item_with_tooltip(
                "footer-filter-pin",
                if pinned { Icon::Pin } else { Icon::PinOff },
                pinned,
                Some(pinned),
                tip,
                key_hint,
                crate::workspace::live_tooltip(entity, |this, cx| {
                    let state_tip = if this.footer.keep_filter_on_nav {
                        t!("footer.filter_retain")
                    } else {
                        t!("footer.filter_reset")
                    };
                    let cmd_tip = crate::commands::with_key(
                        t!("cmd.toggle_keep_pane_filter"),
                        "toggle_keep_pane_filter",
                        cx,
                    );
                    format!("{state_tip}\n{cmd_tip}").into()
                }),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.toggle_keep_filter_on_nav(cx);
                }),
                move |_, cx| {
                    let _ = weak.update(cx, Self::toggle_keep_filter_on_nav);
                },
            )
        });

        let apply_item = show_edit_actions.then(|| {
            let tip = t!("footer.filter_apply").into_owned();
            let weak = cx.entity().downgrade();
            Self::render_filter_action_item(
                "footer-filter-apply",
                Icon::Check,
                false,
                None,
                tip,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.apply_pane_filter(window, cx);
                }),
                move |window, cx| {
                    let _ = weak.update(cx, |this, cx| this.apply_pane_filter(window, cx));
                },
            )
        });

        let activate_item = show_edit_actions.then(|| {
            let tip = t!("footer.filter_activate").into_owned();
            let weak = cx.entity().downgrade();
            Self::render_filter_action_item(
                "footer-filter-activate",
                Icon::Return,
                false,
                None,
                tip,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.activate_pane_filter_selection(window, cx);
                }),
                move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.activate_pane_filter_selection(window, cx);
                    });
                },
            )
        });

        let clear_item = show_filter_actions.then(|| {
            let tip = if focused {
                t!("footer.filter_revert")
            } else {
                t!("footer.clear_filter")
            }
            .into_owned();
            let weak = cx.entity().downgrade();
            Self::render_filter_action_item(
                "pane-filter-clear",
                Icon::Close,
                false,
                None,
                tip,
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if focused {
                        this.revert_pane_filter(window, cx);
                    } else {
                        this.clear_pane_filter(cx);
                        window.focus(&this.list_focus, cx);
                    }
                }),
                move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if focused {
                            this.revert_pane_filter(window, cx);
                        } else {
                            this.clear_pane_filter(cx);
                            window.focus(&this.list_focus, cx);
                        }
                    });
                },
            )
        });

        Some(
            div()
                .id("pane-filter-group")
                .debug_selector(|| "pane-filter-group".to_owned())
                .when(expanded, |d| d.flex_1().min_w_0())
                .when(!expanded, gpui::Styled::flex_none)
                .flex()
                .items_center()
                .gap(theme::s_2())
                .child(filter_box)
                .child(subfolders_item)
                .children(pin_item)
                .children(apply_item)
                .children(activate_item)
                .children(clear_item)
                .into_any_element(),
        )
    }

    /// Renders a compact icon-only action control in the bottom-left pane filter action bar.
    fn render_filter_action_item(
        id: &'static str,
        icon: Icon,
        accent: bool,
        toggled: Option<bool>,
        tip: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_a11y_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let tooltip_builder = crate::workspace::tooltip(tip.clone());
        Self::render_filter_action_item_with_tooltip(
            id,
            icon,
            accent,
            toggled,
            tip,
            None,
            tooltip_builder,
            on_click,
            on_a11y_click,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "compact icon-only action button with custom/live tooltip builder and a11y click"
    )]
    fn render_filter_action_item_with_tooltip(
        id: &'static str,
        icon: Icon,
        accent: bool,
        toggled: Option<bool>,
        tip: String,
        key_hint: Option<String>,
        tooltip_builder: impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_a11y_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let mut el = div()
            .id(id)
            .debug_selector(|| id.to_owned())
            .a11y(gpui::Role::Button, tip)
            .when_some(
                key_hint,
                gpui::StatefulInteractiveElement::aria_keyshortcuts,
            )
            .a11y_on_click(on_a11y_click)
            .h(theme::s_20())
            .w(theme::s_20())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::r_4())
            .cursor_pointer()
            .when(accent, |d| {
                d.bg(theme::signal())
                    .hover(|s| s.bg(theme::accent_hover()))
                    .active(|s| s.bg(theme::accent_pressed()))
            })
            .when(!accent, |d| {
                d.bg(theme::wash()).hover(|s| s.bg(theme::wash_strong()))
            })
            .tooltip(tooltip_builder)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(on_click)
            .child(
                svg()
                    .path(icon.path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(if accent {
                        theme::on_signal()
                    } else {
                        theme::text_muted()
                    }),
            );
        if let Some(state) = toggled {
            el = el.aria_toggled(crate::a11y::toggled(state));
        }
        el.into_any_element()
    }

    /// Renders the Toggle Subfolders control beside the bottom-left pane filter box.
    fn render_subfolders_item(&self, cx: &mut Context<Self>) -> AnyElement {
        let sub_on = self.footer.subfolders_on;
        let state_tip = if sub_on {
            t!("footer.subfolders_on")
        } else {
            t!("footer.subfolders_off")
        };
        let cmd_tip =
            crate::commands::with_key(t!("cmd.toggle_subfolders"), "toggle_subfolders", cx);
        let search_tip =
            crate::commands::with_key(t!("cmd.focus_pane_subfolders"), "focus_pane_subfolders", cx);
        let sub_tip = format!("{state_tip}\n{cmd_tip}\n{search_tip}");
        let key_hint = crate::commands::key_now("toggle_subfolders", cx);
        let ultra_compact = self.footer_ultra_compact();
        let weak = cx.entity().downgrade();
        div()
            .id("footer-toggle-subfolders")
            .debug_selector(|| "footer-toggle-subfolders".to_owned())
            .a11y(gpui::Role::Button, sub_tip)
            .aria_toggled(crate::a11y::toggled(sub_on))
            .when_some(
                key_hint,
                gpui::StatefulInteractiveElement::aria_keyshortcuts,
            )
            .a11y_on_click(move |_, cx| {
                let _ = weak.update(cx, Self::toggle_subfolders);
            })
            .h(theme::s_20())
            .w(if ultra_compact {
                theme::s_20()
            } else {
                theme::s_24()
            })
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::r_4())
            .cursor_pointer()
            .when(sub_on, |d| {
                d.bg(theme::signal())
                    .hover(|s| s.bg(theme::accent_hover()))
                    .active(|s| s.bg(theme::accent_pressed()))
            })
            .when(!sub_on, |d| {
                d.bg(theme::wash()).hover(|s| s.bg(theme::wash_strong()))
            })
            .tooltip(crate::workspace::live_tooltip(cx.entity(), |this, cx| {
                let state_tip = if this.footer.subfolders_on {
                    t!("footer.subfolders_on")
                } else {
                    t!("footer.subfolders_off")
                };
                let cmd_tip =
                    crate::commands::with_key(t!("cmd.toggle_subfolders"), "toggle_subfolders", cx);
                let search_tip = crate::commands::with_key(
                    t!("cmd.focus_pane_subfolders"),
                    "focus_pane_subfolders",
                    cx,
                );
                format!("{state_tip}\n{cmd_tip}\n{search_tip}").into()
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toggle_subfolders(cx);
            }))
            .child(
                svg()
                    .path(Icon::Subfolders.path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(if sub_on {
                        theme::on_signal()
                    } else {
                        theme::text_muted()
                    }),
            )
            .into_any_element()
    }

    /// Resets transient footer filters and flyout state when the status row is turned off in
    /// Settings so items are never left stranded hidden.
    pub(super) fn reset_footer_on_hide(&mut self, cx: &mut Context<Self>) {
        self.close_footer_view_menu(None, cx);
        self.clear_pane_filter(cx);
        self.set_subfolders_mode(false, cx);
        self.restore_categories(cx);
    }

    /// Whether either footer category toggle (folders or files) is currently hiding items.
    pub(crate) const fn category_filtering(&self) -> bool {
        self.footer.any_off()
    }

    /// Eligible `(folder_count, file_count)` in the current listing *before* applying the footer
    /// folder/file toggles. Reuses already-loaded listing or search data with zero extra I/O.
    pub(crate) fn category_counts(&self) -> Option<(usize, usize)> {
        if self.search.mode {
            let results = self
                .search
                .unfiltered
                .as_ref()
                .or(self.search.results.as_ref())?;
            let folders = results
                .hits
                .iter()
                .filter(|h| h.entry.is_dir_like())
                .count();
            return Some((folders, results.hits.len() - folders));
        }
        if self.failed.is_some() || self.show_loading {
            return None;
        }
        let entries = self.base_view()?;
        let folders = entries.iter().filter(|e| e.is_dir_like()).count();
        Some((folders, entries.len() - folders))
    }

    /// Total unfiltered `(folder_count, file_count)` in the current folder source listing (root
    /// directory or flattened subfolders) before applying text/facet or category filters.
    pub(crate) fn category_totals(&self) -> Option<(usize, usize)> {
        if self.search.mode || self.failed.is_some() || self.show_loading {
            return None;
        }
        let entries = self.source_entries()?;
        let folders = entries.iter().filter(|e| e.is_dir_like()).count();
        Some((folders, entries.len() - folders))
    }

    /// Whether the footer category toggles (Folders / Files) are currently available on screen.
    fn category_toggles_shown(&self) -> bool {
        let blank_disc = !self.search.mode
            && self.blank_disc.is_some()
            && self.base_view().is_none_or(|entries| entries.is_empty());
        self.display.status_chip && (self.search.mode || self.failed.is_none()) && !blank_disc
    }

    /// Action handler for `ToggleShowFiles` (`Ctrl+Shift+I`).
    pub(super) fn toggle_show_files_action(
        &mut self,
        _: &ToggleShowFiles,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.category_toggles_shown() {
            return;
        }
        self.toggle_show_files(cx);
    }

    /// Action handler for `ToggleShowFolders` (`Ctrl+I`).
    pub(super) fn toggle_show_folders_action(
        &mut self,
        _: &ToggleShowFolders,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.category_toggles_shown() {
            return;
        }
        self.toggle_show_folders(cx);
    }

    /// Action handler for `ToggleKeepPaneFilter` (`Alt+K`).
    pub(super) fn toggle_keep_filter_action(
        &mut self,
        _: &ToggleKeepPaneFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_filter_shown() {
            return;
        }
        self.toggle_keep_filter_on_nav(cx);
    }

    /// Action handler for `ToggleViewMenu` (`Alt+V`).
    pub(super) fn toggle_view_menu_action(
        &mut self,
        _: &ToggleViewMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.footer.view_menu_open {
            self.close_footer_view_menu(Some(window), cx);
            return;
        }
        if !self.category_toggles_shown() || self.search.mode {
            return;
        }
        self.toggle_footer_view_menu(true, window, cx);
    }

    /// Toggles visibility of folder rows in this pane only.
    pub(crate) fn toggle_show_folders(&mut self, cx: &mut Context<Self>) {
        self.footer.show_folders = !self.footer.show_folders;
        self.after_category_toggle(cx);
    }

    /// Toggles visibility of file rows in this pane only.
    pub(crate) fn toggle_show_files(&mut self, cx: &mut Context<Self>) {
        self.footer.show_files = !self.footer.show_files;
        self.after_category_toggle(cx);
    }

    /// Turns both folder and file visibility back on in this pane.
    pub(crate) fn restore_categories(&mut self, cx: &mut Context<Self>) {
        if self.footer.both_on() {
            return;
        }
        self.footer.show_folders = true;
        self.footer.show_files = true;
        self.after_category_toggle(cx);
    }

    fn after_category_toggle(&mut self, cx: &mut Context<Self>) {
        let had_search_cursor = if self.search.mode {
            self.apply_search_category_filter_for_toggle()
        } else {
            false
        };
        self.after_visibility_changed(None, had_search_cursor, cx);
        cx.notify();
    }

    /// Re-derives visible `search.results` from `search.unfiltered` after a footer category
    /// toggle: keeps the cursor on the same hit if still visible, never conflicts with
    /// `similar_focused()`, and returns whether a hit was under the cursor before filtering.
    fn apply_search_category_filter_for_toggle(&mut self) -> bool {
        let Some(unfiltered) = self.search.unfiltered.clone() else {
            return false;
        };
        let prev_cursor_rel = self
            .search_hit(self.search.cursor)
            .map(|h| Arc::clone(&h.rel));
        let had_cursor = prev_cursor_rel.is_some();
        let filtered =
            filter_search_results(unfiltered, self.footer.show_folders, self.footer.show_files);
        self.search.cursor = if self.similar_focused() {
            None
        } else {
            prev_cursor_rel.and_then(|rel| filtered.hits.iter().position(|h| h.rel == rel))
        };
        self.search.results = Some(filtered);
        had_cursor
    }

    /// Re-derives visible `search.results` from `search.unfiltered` after deleting hits or
    /// closing "Similar results", preserving `sync_search_pick()` delete-reselect and
    /// `similar_focused()` cursor invariants.
    pub(super) fn apply_search_category_filter(&mut self) {
        let Some(unfiltered) = self.search.unfiltered.clone() else {
            return;
        };
        let filtered =
            filter_search_results(unfiltered, self.footer.show_folders, self.footer.show_files);
        let len = filtered.hits.len();
        if !self.similar_focused() {
            self.search.cursor = self.search.cursor.and_then(|ix| {
                if ix < len {
                    Some(ix)
                } else {
                    len.checked_sub(1)
                }
            });
        }
        self.search.results = Some(filtered);
        self.sync_search_pick();
    }

    /// Restores keyboard focus to `list_focus` if a closed footer flyout, hidden pane filter
    /// box, or cancelled hidden rename left focus stranded on an unmounted `FocusHandle`.
    pub(super) fn restore_orphaned_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.footer.view_menu_open && self.footer.view_menu_focus.is_focused(window) {
            window.focus(&self.list_focus, cx);
        }
        let filter_unmounted = !self.pane_filter_shown() || (self.pane.split && !self.pane.active);
        if filter_unmounted
            && self
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            window.focus(&self.list_focus, cx);
        }
        if !self.panel.popup_open
            && (self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self.panel.focus.is_focused(window))
        {
            window.focus(&self.list_focus, cx);
        }
        if let Some(dropped) = self.footer.dropped_focus.take()
            && dropped.is_focused(window)
        {
            window.focus(&self.list_focus, cx);
        }
    }

    /// Closes the footer upward view-mode flyout; returns whether it was open.
    pub(super) fn close_footer_view_menu(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !std::mem::take(&mut self.footer.view_menu_open) {
            return false;
        }
        let return_focus = std::mem::take(&mut self.footer.view_menu_keyboard);
        if let Some(window) = window
            && (return_focus || self.footer.view_menu_focus.is_focused(window))
        {
            window.focus(&self.list_focus, cx);
        }
        crate::motion::Leaving::start(self, (), |this| &mut this.footer.view_menu_closing, cx);
        cx.notify();
        true
    }

    /// Opens or closes the footer upward view-mode flyout.
    pub(super) fn toggle_footer_view_menu(
        &mut self,
        by_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_footer_view_menu(Some(window), cx) {
            return;
        }
        self.close_view_options(cx);
        self.close_sort_options(cx);
        self.close_search_popup(cx);
        self.close_ops(cx);
        self.footer.view_menu_open = true;
        self.footer.view_menu_closing = None;
        self.footer.view_menu_keyboard = by_key;
        self.footer.view_menu_at = ViewChoice::initial_index(self.view_mode, self.icons.size);
        if by_key {
            window.focus(&self.footer.view_menu_focus, cx);
        }
        cx.notify();
    }

    /// Applies `choice` using Arke's existing view commands (target pane only) and dismisses the
    /// flyout.
    fn pick_footer_view_choice(
        &mut self,
        choice: ViewChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_footer_view_menu(Some(window), cx);
        match choice {
            ViewChoice::Details => self.view_details(&ViewDetails, window, cx),
            ViewChoice::List => self.view_list(&ViewList, window, cx),
            ViewChoice::Columns => self.view_columns(&ViewColumns, window, cx),
            ViewChoice::Photos => self.view_photos(&ViewPhotos, window, cx),
            ViewChoice::IconsSmall => self.view_icons_small(&ViewIconsSmall, window, cx),
            ViewChoice::IconsMedium => self.view_icons_medium(&ViewIconsMedium, window, cx),
            ViewChoice::IconsLarge => self.view_icons(&ViewIcons, window, cx),
            ViewChoice::IconsExtraLarge => {
                self.view_icons_xl(&ViewIconsExtraLarge, window, cx);
            }
        }
    }

    /// Keyboard navigation inside the open upward view-mode flyout.
    fn footer_view_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
            || event.keystroke.modifiers.platform
        {
            return;
        }
        let len = VIEW_CHOICES.len();
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close_footer_view_menu(Some(window), cx);
                cx.stop_propagation();
            }
            "up" => {
                self.footer.view_menu_keyboard = true;
                self.footer.view_menu_at = (self.footer.view_menu_at + len - 1) % len;
                cx.stop_propagation();
                cx.notify();
            }
            "down" => {
                self.footer.view_menu_keyboard = true;
                self.footer.view_menu_at = (self.footer.view_menu_at + 1) % len;
                cx.stop_propagation();
                cx.notify();
            }
            "home" => {
                self.footer.view_menu_keyboard = true;
                self.footer.view_menu_at = 0;
                cx.stop_propagation();
                cx.notify();
            }
            "end" => {
                self.footer.view_menu_keyboard = true;
                self.footer.view_menu_at = len - 1;
                cx.stop_propagation();
                cx.notify();
            }
            "tab" => {
                self.footer.view_menu_keyboard = true;
                self.footer.view_menu_at = if event.keystroke.modifiers.shift {
                    (self.footer.view_menu_at + len - 1) % len
                } else {
                    (self.footer.view_menu_at + 1) % len
                };
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "space" => {
                if let Some(&choice) = VIEW_CHOICES.get(self.footer.view_menu_at) {
                    self.pick_footer_view_choice(choice, window, cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Empty state shown when items exist in the listing (or search results) but are hidden by the
    /// footer folder/file toggles. Keeps controls accessible and clearly distinguishes filtering
    /// from an actually empty folder.
    pub(super) fn category_empty_state(cx: &mut Context<Self>) -> AnyElement {
        let icon = svg()
            .path(Icon::Search.path())
            .size(theme::icon_empty())
            .text_color(theme::text_subtle())
            .into_any_element();
        let restore = Self::own_press(
            Button::new("footer-restore-all", t!("footer.show_all"))
                .variant(ButtonVariant::Standard)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.restore_categories(cx);
                }))
                .into_div(),
            cx,
        )
        .into_any_element();
        Self::empty_state_with(
            icon,
            t!("footer.hidden_title").into_owned(),
            Some(t!("footer.hidden_hint").into_owned()),
            Some(restore),
        )
    }

    /// Renders the trailing footer controls group: Folders toggle, Files toggle, and View-mode
    /// flyout trigger (with its upward anchored menu when open).
    #[expect(
        clippy::too_many_lines,
        reason = "assembles folder, file, sort-order, and view-mode footer controls"
    )]
    pub(super) fn render_footer_controls(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let blank_disc = !self.search.mode
            && self.blank_disc.is_some()
            && self.base_view().is_none_or(|entries| entries.is_empty());
        if (!self.search.mode && self.failed.is_some()) || blank_disc {
            return None;
        }
        let counts = self.category_counts();
        let totals = (!self.search.mode && self.is_filtering())
            .then(|| self.category_totals())
            .flatten();
        let compact = self.footer_compact();
        let ultra_compact = self.footer_ultra_compact();
        let folder_order_item = (!self.search.mode).then(|| self.render_folder_order_item(cx));
        let view_trigger = (!self.search.mode)
            .then(|| self.render_view_trigger(compact, ultra_compact, window, cx));
        if counts.is_none() && view_trigger.is_none() {
            return None;
        }

        let folders_item = counts.map(|(folders, _)| {
            let active = self.footer.show_folders;
            let count_text = match totals {
                Some((total_folders, _)) => {
                    format!("{}/{}", format_count(folders), format_count(total_folders))
                }
                None => format_count(folders),
            };
            let state_tip = if active {
                t!("footer.folders_shown", count = count_text)
            } else {
                t!("footer.folders_hidden", count = count_text)
            };
            let cmd_tip =
                crate::commands::with_key(t!("cmd.toggle_show_folders"), "toggle_show_folders", cx);
            let tip = format!("{state_tip}\n{cmd_tip}");
            let key_hint = crate::commands::key_now("toggle_show_folders", cx);
            let weak = cx.entity().downgrade();
            let entity = cx.entity();
            Self::render_category_item(
                "footer-toggle-folders",
                if active {
                    Icon::FolderFilled
                } else {
                    Icon::FolderOutline
                },
                count_text,
                active,
                ultra_compact,
                tip,
                key_hint,
                crate::workspace::live_tooltip(entity, |this, cx| {
                    let count_text = this.category_counts().map_or_default(|(folders, _)| {
                        let totals = (!this.search.mode && this.is_filtering())
                            .then(|| this.category_totals())
                            .flatten();
                        match totals {
                            Some((total_folders, _)) => {
                                format!("{}/{}", format_count(folders), format_count(total_folders))
                            }
                            None => format_count(folders),
                        }
                    });
                    let state_tip = if this.footer.show_folders {
                        t!("footer.folders_shown", count = count_text)
                    } else {
                        t!("footer.folders_hidden", count = count_text)
                    };
                    let cmd_tip = crate::commands::with_key(
                        t!("cmd.toggle_show_folders"),
                        "toggle_show_folders",
                        cx,
                    );
                    format!("{state_tip}\n{cmd_tip}").into()
                }),
                cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_show_folders(cx)),
                move |_, cx| {
                    let _ = weak.update(cx, Self::toggle_show_folders);
                },
            )
        });

        let files_item = counts.map(|(_, files)| {
            let active = self.footer.show_files;
            let count_text = match totals {
                Some((_, total_files)) => {
                    format!("{}/{}", format_count(files), format_count(total_files))
                }
                None => format_count(files),
            };
            let state_tip = if active {
                t!("footer.files_shown", count = count_text)
            } else {
                t!("footer.files_hidden", count = count_text)
            };
            let cmd_tip =
                crate::commands::with_key(t!("cmd.toggle_show_files"), "toggle_show_files", cx);
            let tip = format!("{state_tip}\n{cmd_tip}");
            let key_hint = crate::commands::key_now("toggle_show_files", cx);
            let weak = cx.entity().downgrade();
            let entity = cx.entity();
            Self::render_category_item(
                "footer-toggle-files",
                if active {
                    Icon::FileFilled
                } else {
                    Icon::FileOutline
                },
                count_text,
                active,
                ultra_compact,
                tip,
                key_hint,
                crate::workspace::live_tooltip(entity, |this, cx| {
                    let count_text = this.category_counts().map_or_default(|(_, files)| {
                        let totals = (!this.search.mode && this.is_filtering())
                            .then(|| this.category_totals())
                            .flatten();
                        match totals {
                            Some((_, total_files)) => {
                                format!("{}/{}", format_count(files), format_count(total_files))
                            }
                            None => format_count(files),
                        }
                    });
                    let state_tip = if this.footer.show_files {
                        t!("footer.files_shown", count = count_text)
                    } else {
                        t!("footer.files_hidden", count = count_text)
                    };
                    let cmd_tip = crate::commands::with_key(
                        t!("cmd.toggle_show_files"),
                        "toggle_show_files",
                        cx,
                    );
                    format!("{state_tip}\n{cmd_tip}").into()
                }),
                cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_show_files(cx)),
                move |_, cx| {
                    let _ = weak.update(cx, Self::toggle_show_files);
                },
            )
        });

        Some(
            div()
                .id("pane-footer-controls")
                .debug_selector(|| "pane-footer-controls".to_owned())
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_2())
                .children(folders_item)
                .children(files_item)
                .children(folder_order_item)
                .children(view_trigger)
                .into_any_element(),
        )
    }

    /// Renders the 3-way folder sort order cycle control (Folders first / Files first / Mixed)
    /// between the folder/file counts and the view-mode trigger.
    fn render_folder_order_item(&self, cx: &mut Context<Self>) -> AnyElement {
        let (icon, state_tip) = match self.folder_order() {
            FolderOrder::First | FolderOrder::AlwaysFirst => {
                (Icon::FoldersFirst, t!("footer.sort_folders_first"))
            }
            FolderOrder::FilesFirst => (Icon::FilesFirst, t!("footer.sort_files_first")),
            FolderOrder::Mixed => (Icon::FoldersMixed, t!("footer.sort_folders_mixed")),
        };
        let cmd_tip =
            crate::commands::with_key(t!("cmd.cycle_folder_order"), "cycle_folder_order", cx);
        let tip = format!("{state_tip}\n{cmd_tip}");
        let key_hint = crate::commands::key_now("cycle_folder_order", cx);
        let ultra_compact = self.footer_ultra_compact();
        let weak = cx.entity().downgrade();
        div()
            .id("footer-folder-order")
            .debug_selector(|| "footer-folder-order".to_owned())
            .a11y(gpui::Role::Button, tip)
            .when_some(
                key_hint,
                gpui::StatefulInteractiveElement::aria_keyshortcuts,
            )
            .a11y_on_click(move |_, cx| {
                let _ = weak.update(cx, Self::cycle_folder_sort_order);
            })
            .h(theme::s_20())
            .w(if ultra_compact {
                theme::s_20()
            } else {
                theme::s_24()
            })
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::r_4())
            .cursor_pointer()
            .bg(theme::wash())
            .hover(|s| s.bg(theme::wash_strong()))
            .tooltip(crate::workspace::live_tooltip(cx.entity(), |this, cx| {
                let state_tip = match this.folder_order() {
                    FolderOrder::First | FolderOrder::AlwaysFirst => {
                        t!("footer.sort_folders_first")
                    }
                    FolderOrder::FilesFirst => t!("footer.sort_files_first"),
                    FolderOrder::Mixed => t!("footer.sort_folders_mixed"),
                };
                let cmd_tip = crate::commands::with_key(
                    t!("cmd.cycle_folder_order"),
                    "cycle_folder_order",
                    cx,
                );
                format!("{state_tip}\n{cmd_tip}").into()
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.cycle_folder_sort_order(cx);
            }))
            .child(
                svg()
                    .path(icon.path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(theme::text_muted()),
            )
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "footer category count toggle with live tooltip builder and click handlers"
    )]
    fn render_category_item(
        id: &'static str,
        icon: Icon,
        count: String,
        active: bool,
        ultra_compact: bool,
        tip: String,
        key_hint: Option<String>,
        tooltip_builder: impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_a11y_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let icon_color = if active {
            theme::text_muted()
        } else {
            theme::text_subtle()
        };
        div()
            .id(id)
            .debug_selector(|| id.to_owned())
            .a11y(gpui::Role::Button, tip)
            .aria_toggled(crate::a11y::toggled(active))
            .when_some(
                key_hint,
                gpui::StatefulInteractiveElement::aria_keyshortcuts,
            )
            .a11y_on_click(on_a11y_click)
            .h(theme::s_20())
            .px(if ultra_compact {
                theme::s_2()
            } else {
                theme::s_4()
            })
            .flex_none()
            .flex()
            .items_center()
            .gap(theme::s_2())
            .rounded(theme::r_4())
            .cursor_pointer()
            .text_size(theme::fs_12())
            .when(active, |d| {
                d.bg(theme::wash())
                    .text_color(theme::text())
                    .hover(|s| s.bg(theme::wash_strong()))
            })
            .when(!active, |d| {
                d.bg(theme::clear())
                    .text_color(theme::text_subtle())
                    .opacity(0.6)
                    .hover(|s| s.bg(theme::wash()).opacity(1.))
            })
            .tooltip(tooltip_builder)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(on_click)
            .child(
                svg()
                    .path(icon.path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(icon_color),
            )
            .child(div().flex_none().child(count))
            .into_any_element()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "footer view-mode trigger with scrim and upward anchored flyout"
    )]
    fn render_view_trigger(
        &self,
        compact: bool,
        ultra_compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.footer.view_menu_open;
        let mode_label = active_view_label(self.view_mode);
        let a11y_label = t!("footer.view_mode_tip", mode = mode_label).into_owned();
        let tip = crate::commands::with_key(&a11y_label, "toggle_view_menu", cx);
        let key_hint = crate::commands::key_now("toggle_view_menu", cx);
        let chevron = svg()
            .path(Icon::ChevronRight.path())
            .size(theme::icon_sm())
            .flex_none()
            .text_color(if open {
                theme::text()
            } else {
                theme::text_subtle()
            })
            .with_transformation(gpui::Transformation::rotate(gpui::radians(if open {
                std::f32::consts::FRAC_PI_2
            } else {
                -std::f32::consts::FRAC_PI_2
            })));
        let trigger = div()
            .id("footer-view-mode")
            .debug_selector(|| "footer-view-mode".to_owned())
            .a11y_button(a11y_label)
            .when_some(
                key_hint,
                gpui::StatefulInteractiveElement::aria_keyshortcuts,
            )
            .a11y_open_close(open, cx.entity().downgrade(), |this, window, cx| {
                this.toggle_footer_view_menu(true, window, cx);
            })
            .h(theme::s_20())
            .px(if ultra_compact {
                theme::s_2()
            } else {
                theme::s_4()
            })
            .flex_none()
            .flex()
            .items_center()
            .gap(theme::s_2())
            .rounded(theme::r_4())
            .cursor_pointer()
            .text_size(theme::fs_12())
            .when(open, |d| {
                d.bg(theme::wash_strong()).text_color(theme::text())
            })
            .when(!open, |d| {
                d.bg(theme::wash())
                    .text_color(theme::text_muted())
                    .hover(|s| s.bg(theme::wash_strong()).text_color(theme::text()))
            })
            .when(!open, |d| d.tooltip(crate::workspace::tooltip(tip)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.toggle_footer_view_menu(false, window, cx);
                }),
            )
            .child(
                svg()
                    .path(active_view_icon(self.view_mode).path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(if open {
                        theme::text()
                    } else {
                        theme::text_muted()
                    }),
            )
            .when(!compact, |d| {
                d.child(div().flex_none().child(mode_label.into_owned()))
            })
            .child(chevron);

        let mut root = div().relative().flex_none().child(trigger);
        if open {
            let viewport = window.viewport_size();
            let scrim = deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("footer-view-scrim")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.close_footer_view_menu(Some(window), cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.close_footer_view_menu(Some(window), cx);
                            }),
                        ),
                ),
            )
            .with_priority(1);
            let panel = crate::motion::appear(
                div().child(self.render_view_menu_panel(window, cx)),
                "footer-view-appear",
                0.,
                crate::motion::NUDGE,
            );
            root = root.child(scrim).child(Self::render_view_flyout(panel));
        } else if let Some(ghost) = &self.footer.view_menu_closing {
            let panel = crate::motion::leave(
                div().child(self.render_view_menu_panel(window, cx)),
                ghost.id("footer-view-leave"),
                0.,
                crate::motion::NUDGE,
            );
            root = root.child(Self::render_view_flyout(panel));
        }
        root.into_any_element()
    }

    /// Upward flyout container anchored right above the footer view-mode trigger.
    fn render_view_flyout(panel: AnyElement) -> impl IntoElement + use<> {
        div()
            .absolute()
            .bottom(theme::s_24() + theme::s_2())
            .right_0()
            .child(
                deferred(
                    anchored()
                        .anchor(gpui::Anchor::BottomRight)
                        .snap_to_window_with_margin(theme::s_8())
                        .child(panel),
                )
                .with_priority(2),
            )
    }

    fn render_view_menu_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open = self.footer.view_menu_open;
        let mode = self.view_mode;
        let icon_size = self.icons.size;
        let kb = self.footer.view_menu_keyboard;
        let at = self.footer.view_menu_at;
        let menu_focused = self.footer.view_menu_focus.is_focused(window);
        let rows = VIEW_CHOICES
            .into_iter()
            .enumerate()
            .flat_map(|(ix, choice)| {
                let sep = choice.starts_group().then(|| {
                    div()
                        .h(px(1.))
                        .my(theme::s_4())
                        .mx(theme::s_8())
                        .bg(theme::line())
                        .into_any_element()
                });
                let active = choice.is_active(mode, icon_size);
                let mut row = MenuRow::new(choice.id(), choice.label().into_owned())
                    .selector(choice.id())
                    .icon(choice.icon())
                    .marks(true)
                    .checked(active)
                    .bold(active)
                    .highlighted(open && kb && at == ix);
                if open {
                    row = row.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.pick_footer_view_choice(choice, window, cx);
                    }));
                }
                if let Some(shortcut) = choice.shortcut(cx) {
                    row = row.shortcut(shortcut);
                }
                let row_el = row
                    .into_div()
                    .when(
                        open && kb && at == ix,
                        gpui::StatefulInteractiveElement::a11y_focus_override,
                    )
                    .into_any_element();
                sep.into_iter().chain([row_el])
            });
        div()
            .id("footer-view-menu")
            .debug_selector(|| "footer-view-menu".to_owned())
            .role(gpui::Role::Menu)
            .aria_label(t!("view.layout"))
            // Only track focus when opened from the keyboard; mouse opens leave focus in the list.
            .when(open && menu_focused, |d| {
                d.track_focus(&self.footer.view_menu_focus)
                    .on_key_down(cx.listener(Self::footer_view_menu_key))
            })
            .when(open, gpui::InteractiveElement::occlude)
            .w(flyout_w())
            .flex()
            .flex_col()
            .py(theme::s_4())
            .rounded(theme::r_12())
            .bg(theme::overlay())
            .shadow(theme::elev_menu())
            .ui_font()
            .text_size(theme::fs_14())
            .text_color(theme::text())
            .children(rows)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use arke_core::{Entry, EntryKind, SearchHit, SearchResults};

    use super::*;

    fn hit(rel: &str, is_dir: bool) -> Arc<SearchHit> {
        let kind = if is_dir {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        let name = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
        Arc::new(SearchHit {
            rel: Arc::from(rel),
            entry: Entry::new(name, kind, 1, None, 0),
            snippet: None,
        })
    }

    /// Regression (Nit #15): when `results.matched > results.hits.len()` (capped hits) and
    /// category filtering drops all visible hits, `matched` must drop to 0 instead of remaining at
    /// `matched - hits.len()`.
    #[test]
    fn filter_search_results_handles_capped_matched_count() {
        let raw = SearchResults {
            generation: 1,
            root: PathBuf::from("."),
            hits: Arc::new(vec![hit("dir_a", true), hit("dir_b", true)]),
            matched: 20_000,
            similar: 0,
            scanned: 20_000,
            errors: 0,
            searching: false,
            contents: false,
            read: 0,
            truncated: false,
        };
        let filtered = filter_search_results(raw, false, true);
        assert!(filtered.hits.is_empty());
        assert_eq!(filtered.matched, 0);
    }

    /// Regression (Major #7): `CategoryCache` holds a weak `ListOf` reference so replacing an
    /// `Arc<Vec<Entry>>` (even if the allocator reuses the same address) never serves stale items.
    #[test]
    fn category_cache_distinguishes_replaced_arc_at_same_generation_and_version() {
        let cache = CategoryCache {
            list: super::super::groups::ListOf::new(&Arc::new(vec![Entry::new(
                "old.txt",
                EntryKind::File,
                1,
                None,
                0,
            )])),
            key: (1, 1, false, true),
            entries: Arc::new(vec![Entry::new("old.txt", EntryKind::File, 1, None, 0)]),
        };
        // The original Arc was dropped, so its weak `ListOf` must never match a newly allocated
        // Arc even with the same generation, version, and length.
        let fresh = Arc::new(vec![Entry::new("new.txt", EntryKind::File, 1, None, 0)]);
        assert!(!cache.list.is(&fresh));
    }
}

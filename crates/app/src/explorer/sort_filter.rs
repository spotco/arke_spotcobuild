// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! What the list shows and in which order: sorting (inline, or in the background for large
//! folders) and the filter box and search on top of it.

use rust_i18n::t;
use std::path::Path;
use std::sync::Arc;

use arke_core::index_query::{Clock, Query};
use arke_core::service::resort;
use arke_core::{Entry, Gen, GroupKey, SortColumn, SortSpec};
use gpui::{Context, Entity, Focusable, ScrollStrategy, Window};

use super::filters::Filtered;
use super::{
    Explorer, FocusComputerSearch, FocusFilter, FocusSearch, INLINE_FILTER_MAX, SelectNext,
    ToggleSearchMode, ViewMode, groups, scope,
};
use crate::settings::SettingsStore;
use crate::shell::Shell;
use crate::text_input::{InputEvent, TextInput};

/// When only folder sizes changed and the list is this small, resort inline (about 10k comparisons,
/// well under 1 ms).
const INLINE_SORT_MAX: usize = 1_000;

/// What a sort needs besides the entries: folder sizes (by name) for a size sort, pictures' pixel
/// counts (by name) for a Dimensions sort, lengths in milliseconds (by name) for a Length sort and
/// bitrates (by name) for a Bitrate sort.
#[derive(Default)]
struct SortExtras {
    dir_sizes: Option<Arc<std::collections::HashMap<Arc<str>, u64>>>,
    pixels: Option<std::collections::HashMap<Arc<str>, u64>>,
    lengths: Option<std::collections::HashMap<Arc<str>, u64>>,
    bitrates: Option<std::collections::HashMap<Arc<str>, u64>>,
}

/// The versions of what a sort used: folder sizes, system type names, picture sizes, media details
/// (`None` where unused).
type SortRevs = (Option<u64>, Option<u32>, Option<u64>, Option<u64>);

/// Returns a sorted copy. When sorting by size, `extras` supplies folder sizes; by Dimensions,
/// pixel counts; by Length, lengths; by Bitrate, bitrates.
fn sort_entries(entries: &[Entry], spec: SortSpec, extras: &SortExtras) -> Vec<Entry> {
    if extras.dir_sizes.is_none()
        && extras.pixels.is_none()
        && extras.lengths.is_none()
        && extras.bitrates.is_none()
    {
        return resort(entries, spec);
    }
    spec.sorted_with_extras(
        entries,
        extras.dir_sizes.as_deref(),
        extras.pixels.as_ref(),
        extras.lengths.as_ref(),
        extras.bitrates.as_ref(),
    )
}

/// [`Explorer::list_sort`] for a list sorted by `sort` and grouped by `grouping` in `view_mode`.
pub(super) fn grouped_sort(
    sort: SortSpec,
    view_mode: ViewMode,
    grouping: groups::Grouping,
    shell: &dyn Shell,
) -> SortSpec {
    // The photo wall has no sections: its timeline runs over the list instead (#289). Nor
    // does the List view, whose columns run through the list's order (#364).
    if !grouping.on
        || matches!(
            view_mode,
            ViewMode::Columns | ViewMode::Photos | ViewMode::List
        )
    {
        return sort;
    }
    sectioned_sort(sort, grouping, groups::day_buckets(shell))
}

/// `sort` with the sections `grouping` asks for, dates counted from `days`.
pub(super) fn sectioned_sort(
    sort: SortSpec,
    grouping: groups::Grouping,
    days: groups::Today,
) -> SortSpec {
    let mut spec = sort;
    if grouping.folders_own {
        spec.mixed = false;
    } else if grouping.cuts_folders_up(&sort) {
        // Their group goes first, as when the list is grouped by another column than the sort's.
        spec.mixed = false;
        spec.always_first = true;
        spec.files_first = false;
    }
    if let Some(column) = grouping.by.filter(|c| *c != sort.column) {
        spec.group = Some(GroupKey {
            column,
            ascending: column.starts_ascending(),
            folders_own: grouping.folders_own,
            days,
        });
        return spec;
    }
    // By name, the sort's own column: the letter groups still lead, then the names within
    // each. A Chinese name files under its pinyin initial (#1403), which the name order
    // (Windows' sort keys) doesn't put beside the Latin names of that letter.
    if sort.column == SortColumn::Name {
        spec.group = Some(GroupKey {
            column: SortColumn::Name,
            ascending: sort.ascending,
            folders_own: grouping.folders_own,
            days,
        });
        return spec;
    }
    if !grouping.folders_own {
        spec.sections = Some(days);
        if spec.date_sections().is_none() {
            spec.sections = None;
        }
    }
    spec
}

impl Explorer {
    /// The user picked a sort (column header): show it and remember it for this folder.
    pub(crate) fn set_sort(&mut self, sort: SortSpec, cx: &mut Context<Self>) {
        self.apply_sort(sort, cx);
        self.remember_folder_view(cx);
    }

    /// The order the list is kept in: the chosen sort, plus what grouping needs of it. Grouped by
    /// the sort's own date column with folders kept apart, the date sections, so folders go into
    /// their date's section (#286); grouped by name or another column, the groups (#402), by name
    /// with the folders in those of their letters (#1814). Folders as a
    /// group of their own keep them apart from files (#995). Not grouped, the sort as it is.
    pub(crate) fn list_sort(&self) -> SortSpec {
        grouped_sort(
            self.sort,
            self.view_mode,
            self.group_choice(),
            self.services.shell.as_ref(),
        )
    }

    /// Shows the list in `sort` without recording it anywhere (defaults, remembered views).
    pub(super) fn apply_sort(&mut self, sort: SortSpec, cx: &mut Context<Self>) {
        self.sort = sort;
        self.tree_resort();
        self.levels_resort();
        self.ensure_sorted(cx);
        if self.subfolders_active() {
            self.footer.subfolders_service.set_sort(self.list_sort());
        }
        cx.notify();
    }

    /// Resorts on the background executor if the list order doesn't match the chosen sort
    /// (100k items take tens of ms, too slow for the UI thread).
    ///
    /// Sorting by size uses the background-computed folder sizes (`explorer/sizes.rs`). Resort when
    /// sizes change or when the list changes, since listings from the service carry no folder
    /// sizes.
    pub(super) fn ensure_sorted(&mut self, cx: &mut Context<Self>) {
        let Some(model) = &self.model else { return };
        let want = self
            .sort
            .uses(SortColumn::Size)
            .then(|| self.folder_sizes.revision())
            .flatten();
        // What this listing was last sorted by, if it was.
        let sorted_by = |seen: Option<(Gen, u64, u64)>| {
            seen.filter(|o| (o.0, o.1) == (model.generation, model.version))
                .map(|o| o.2)
        };
        let have = sorted_by(self.resort.sizes);
        let want_type = self
            .sort
            .uses(SortColumn::Type)
            .then(arke_core::format::type_names_version);
        // Picture sizes: only once every header is read, so the rows reorder once and don't jump
        // as the sizes come in (`explorer/dimensions.rs`).
        let want_pixels = self
            .sort
            .uses(SortColumn::Dimensions)
            .then(|| self.reads.sort_revision(model.generation, model.version))
            .flatten();
        let have_pixels = sorted_by(self.resort.pixels);
        // The same for what the Length and Bitrate columns read (`explorer/reads.rs`).
        let by_length = self.sort.uses(SortColumn::Length);
        let by_bitrate = self.sort.uses(SortColumn::Bitrate);
        let want_media = (by_length || by_bitrate)
            .then(|| self.reads.sort_revision(model.generation, model.version))
            .flatten();
        let have_media = sorted_by(self.resort.media);
        let list_sort = self.list_sort();
        let key = (
            model.generation,
            model.version,
            list_sort,
            want,
            want_type,
            want_pixels,
            want_media,
        );
        // Column and direction already match; only folder sizes (or type names, or picture sizes,
        // or media details) are out of date.
        let only_sizes = model.sorted_by == list_sort;
        if (only_sizes
            && have == want
            && have_pixels == want_pixels
            && have_media == want_media
            && self.resort.type_names == want_type)
            || self.resort.inflight == Some(key)
        {
            return;
        }
        // The order was sorted by folder sizes, but for an older listing.
        let listing_changed = self
            .resort
            .sizes
            .is_some_and(|o| (o.0, o.1) != (model.generation, model.version));
        if only_sizes
            && self.sort.uses(SortColumn::Size)
            && !listing_changed
            && self.folder_sizes.computing()
        {
            // Folder sizes are still coming in: the rows keep their places (sizes fill in where
            // they are) and the list reorders once, when the last one is known. Reordering as
            // each arrived made the rows jump around under the pointer. Not when the listing
            // changed meanwhile (a fresh listing knows no folder sizes, so its folders come in
            // name order): that sorts once now with the sizes known so far.
            return;
        }
        let spec = list_sort;
        let extras = SortExtras {
            dir_sizes: want.map(|_| self.folder_sizes.snapshot()),
            pixels: want_pixels.map(|_| self.reads.pixel_counts()),
            lengths: want_media
                .filter(|_| by_length)
                .map(|_| self.reads.millis()),
            bitrates: want_media
                .filter(|_| by_bitrate)
                .map(|_| self.reads.bitrates()),
        };
        let revs = (want, want_type, want_pixels, want_media);
        let (generation, version) = (model.generation, model.version);
        if only_sizes && model.entries.len() <= INLINE_SORT_MAX {
            // Small lists sort inline (under 1 ms) so a refresh doesn't briefly show name order.
            let sorted = sort_entries(&model.entries, spec, &extras);
            self.apply_sorted(sorted, spec, revs, cx);
            return;
        }
        self.resort.inflight = Some(key);
        let entries = Arc::clone(&model.entries);
        self.resort.task = Some(cx.spawn(async move |this, cx| {
            let sorted = cx
                .background_executor()
                .spawn(async move { sort_entries(&entries, spec, &extras) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.resort.inflight = None;
                if let Some(model) = this.model.as_ref()
                    && model.generation == generation
                    && model.version == version
                    && this.list_sort() == spec
                {
                    this.apply_sorted(sorted, spec, revs, cx);
                    // The user changed the sort: keep the selected item on screen. Don't scroll
                    // when only folder sizes arrived.
                    if !only_sizes && let Some(ix) = this.cursor {
                        this.scroll_to_index(ix, ScrollStrategy::Nearest);
                    }
                }
                // Resort if anything changed or the sort was switched again meanwhile.
                this.ensure_sorted(cx);
            });
        }));
    }

    /// Swaps in the sorted list. `revs` are the versions of what the sort used: folder sizes, system
    /// type names, picture sizes and media details (`None` if unused).
    fn apply_sorted(
        &mut self,
        sorted: Vec<Entry>,
        spec: SortSpec,
        (sizes_rev, type_rev, pixels_rev, media_rev): SortRevs,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.model.as_mut() else {
            return;
        };
        model.replace_sorted(Arc::new(sorted), spec);
        self.resort.type_names = type_rev;
        self.resort.sizes = sizes_rev.map(|rev| (model.generation, model.version, rev));
        self.resort.pixels = pixels_rev.map(|rev| (model.generation, model.version, rev));
        if pixels_rev.is_some() {
            // Same pictures, a new version of the listing: their sizes are all still known.
            self.reads.ordered(model.generation, model.version);
        }
        self.resort.media = media_rev.map(|rev| (model.generation, model.version, rev));
        if media_rev.is_some() {
            self.reads.ordered(model.generation, model.version);
        }
        self.ensure_filtered(cx);
        self.resolve_cursor();
        self.keep_arrival_in_view();
        cx.notify();
    }

    /// The folder we came from was scrolled to when the list was first shown, in name order.
    /// Folder sizes then move it, so while they are still coming in each re-sort brings it back
    /// to the middle (#161). Stops once the sizes are all in, the sort no longer uses them, or
    /// the cursor moved elsewhere.
    fn keep_arrival_in_view(&mut self) {
        let Some(name) = self.arrival_focus.clone() else {
            return;
        };
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let settled = !self.sort.uses(SortColumn::Size)
            || (self.folder_sizes.of(&model.path)
                && !self.folder_sizes.computing()
                && self.folder_sizes.revision().is_some());
        if settled {
            self.arrival_focus = None;
        }
        if self.selection.cursor_name() != Some(&name) {
            self.arrival_focus = None;
            return;
        }
        if let Some(ix) = self.cursor {
            self.scroll_to_index(ix, ScrollStrategy::Center);
        }
    }

    // ───────────────────────── Filter and search ─────────────────────────

    /// Eligible entries before applying the pane footer's folder/file visibility toggles (#377):
    /// text/facet filter results when a query or pane filter is active, otherwise the active
    /// source listing (flattened subfolders when enabled, or the folder / Details tree).
    pub(super) fn base_view(&self) -> Option<Arc<Vec<Entry>>> {
        if let Some(f) = self.shown_filter() {
            // Keep the previous result while the filter recomputes so the full list doesn't flash
            // back.
            return Some(Arc::clone(&f.entries));
        }
        if self.footer.both_on()
            && !self.subfolders_active()
            && let Some(tree) = self.tree_view()
        {
            return Some(tree);
        }
        self.source_entries()
    }

    /// The displayed list: filter results when there's a query or pane filter, otherwise the
    /// active source listing (current folder or flattened subfolders), composed with the pane
    /// footer's folder/file visibility toggles (#377).
    pub(crate) fn view(&self) -> Option<Arc<Vec<Entry>>> {
        let (generation, version, _) = self.source_key()?;
        let base = self.base_view()?;
        if self.footer.both_on() {
            return Some(base);
        }
        Some(self.footer.filter_cached(generation, version, &base))
    }

    /// No name and no filters to search for (blank, or `content:""` still being typed).
    pub(crate) fn nothing_to_search(&self) -> bool {
        // The clock only shifts date ranges, which doesn't change whether there are any.
        Query::parse(&self.query, Clock::default()).is_empty()
    }

    pub(super) fn is_filtering(&self) -> bool {
        !self.search.mode && (!self.query.trim().is_empty() || self.pane_filter_active())
    }

    pub(super) fn ensure_filtered(&mut self, cx: &mut Context<Self>) {
        if !self.is_filtering() {
            self.filter.clear();
            return;
        }
        let (Some(entries), Some(key)) = (self.source_entries(), self.filter_key(cx)) else {
            return;
        };
        if self.filter.result.as_ref().is_some_and(|f| f.key == key)
            || self.filter.inflight.as_ref() == Some(&key)
        {
            return;
        }
        let clock = crate::platform::sys::clock();
        let mut top_query =
            (!self.query.trim().is_empty()).then(|| Query::parse(&self.query, clock));
        let pane_query = self
            .pane_filter_active()
            .then(|| Query::parse(&self.footer.filter_text, clock));
        let among = top_query.as_mut().and_then(|q| self.tagged_here(q, cx));
        let similar = key.4;
        if let Some(query) = top_query.as_ref().filter(|q| q.content_needle().is_some()) {
            let candidates = match &pane_query {
                Some(pane) => Arc::new(
                    arke_core::filter::filter_by_query(&entries, pane, similar)
                        .map_or_else(Vec::new, |hits| hits.entries),
                ),
                None => entries,
            };
            self.start_content_filter(key, candidates, query.clone(), among, cx);
            return;
        }
        self.filter.content = None;
        let run_filter = move |entries: &[Entry],
                               top: Option<&Query>,
                               pane: Option<&Query>,
                               among: Option<&super::tagging::Among>| {
            match (top, pane) {
                (Some(top), Some(pane)) => {
                    let first = super::tagging::find(entries, top, among, similar);
                    arke_core::filter::filter_by_query(&first.entries, pane, similar)
                        .unwrap_or_default()
                }
                (Some(top), None) => super::tagging::find(entries, top, among, similar),
                (None, Some(pane)) => {
                    arke_core::filter::filter_by_query(entries, pane, similar).unwrap_or_default()
                }
                (None, None) => arke_core::filter::NameHits::default(),
            }
        };
        let primary_query = pane_query
            .as_ref()
            .or(top_query.as_ref())
            .cloned()
            .unwrap_or_else(|| Query::parse("", clock));
        if entries.len() <= INLINE_FILTER_MAX {
            let found = run_filter(
                &entries,
                top_query.as_ref(),
                pane_query.as_ref(),
                among.as_ref(),
            );
            self.filter.result = Some(Filtered::new(key, &primary_query, found));
            self.filter.inflight = None;
            self.filter.task = None;
            self.drop_filtered_out();
            return;
        }
        self.filter.inflight = Some(key.clone());
        self.filter.task = Some(cx.spawn(async move |this, cx| {
            let (primary_query, found) = cx
                .background_executor()
                .spawn(async move {
                    let found = run_filter(
                        &entries,
                        top_query.as_ref(),
                        pane_query.as_ref(),
                        among.as_ref(),
                    );
                    (primary_query, found)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.filter.inflight = None;
                if this.is_filtering() && this.filter_key(cx).as_ref() == Some(&key) {
                    this.filter.result = Some(Filtered::new(key, &primary_query, found));
                    this.drop_filtered_out();
                    this.cancel_hidden_rename(None, cx);
                    this.resolve_cursor();
                    cx.notify();
                }
                // Recompute if anything changed or the query was edited meanwhile.
                this.ensure_filtered(cx);
            });
        }));
    }

    /// Whether any visibility filter is currently hiding items from the folder listing (text/facet
    /// filter, footer category toggles, or future folder filters).
    pub(crate) fn has_list_filter(&self) -> bool {
        self.is_filtering() || self.category_filtering()
    }

    /// Whether `name` (entry name in folder mode, or `rel` in search mode) is currently visible.
    pub(crate) fn is_entry_visible_now(&self, name: &str) -> bool {
        if self.search.mode {
            self.search
                .results
                .as_ref()
                .is_some_and(|r| r.hits.iter().any(|h| &*h.rel == name))
        } else {
            self.view()
                .is_some_and(|v| v.iter().any(|e| &*e.name == name))
        }
    }

    /// Whether a text/content filter is active and its currently shown result lags the latest
    /// listing version (still computing in the background). While stale, pruning selection or
    /// disarming pending renames waits for the fresh filter result to land.
    fn text_filter_stale(&self) -> bool {
        if !self.is_filtering() {
            return false;
        }
        self.source_key().is_some_and(|(generation, version, _)| {
            self.shown_filter()
                .is_none_or(|f| f.key.0 != generation || f.key.1 != version)
        })
    }

    /// Cancels an in-progress inline rename if the lead item is no longer visible under the
    /// active filters, and prunes any hidden entries from a batch rename so hidden items are
    /// never re-selected on commit. Returns keyboard focus to the file list if the rename box
    /// held focus.
    pub(super) fn cancel_hidden_rename(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if !self.search.mode && self.text_filter_stale() {
            return;
        }
        let Some(lead_hidden) = self
            .renaming
            .as_ref()
            .filter(|r| r.level.is_none())
            .map(|r| !self.is_entry_visible_now(&r.name))
        else {
            return;
        };
        if lead_hidden {
            if let Some(renaming) = self.renaming.take() {
                let focus = renaming.input.read(cx).focus_handle(cx);
                if let Some(window) = window {
                    if focus.is_focused(window) {
                        window.focus(&self.list_focus, cx);
                    }
                } else {
                    self.footer.dropped_focus = Some(focus);
                }
            }
            return;
        }
        // Lead item is still visible: prune any hidden items from a mixed batch rename so they
        // cannot be resurrected in selection or renamed on commit.
        let batch_len = self.renaming.as_ref().map_or(0, |r| r.batch.len());
        if batch_len > 0 {
            let kept: Vec<Arc<str>> = self.renaming.as_ref().map_or_default(|r| {
                r.batch
                    .iter()
                    .filter(|n| self.is_entry_visible_now(n))
                    .cloned()
                    .collect()
            });
            if let Some(renaming) = self.renaming.as_mut() {
                renaming.batch = if kept.len() > 1 { kept } else { Vec::new() };
            }
        }
    }

    /// Enforces the shared visibility invariant whenever a filter hides or shows items:
    /// hidden items are never selected, never actively renamed, and never stay armed for delayed
    /// rename. Single hook for text/facet filters, footer category toggles, and future filters.
    pub(super) fn after_visibility_changed(
        &mut self,
        window: Option<&mut Window>,
        had_search_cursor: bool,
        cx: &mut Context<Self>,
    ) {
        self.similar.unfocus();
        if self.search.mode {
            self.drop_hidden_search_selection(had_search_cursor);
        } else {
            self.drop_filtered_out();
            self.resolve_cursor();
        }
        self.cancel_hidden_rename(window, cx);
    }

    /// A filter is active or the folder's content changed under a filter: hidden items leave the
    /// selection (and any delayed rename armed for an item that arrived hidden is disarmed), so
    /// the status bar, preview, and every action (delete, cut, drag, ...) only ever see visible
    /// items. They don't come back selected when the filter is cleared.
    pub(super) fn drop_filtered_out(&mut self) {
        if !self.has_list_filter() || self.text_filter_stale() {
            return;
        }
        let Some(view) = self.view() else {
            return;
        };
        let before = self.selection.len();
        self.selection.retain_visible(&view);
        if self.selection.len() != before {
            self.press.on_release = None;
        }
        if !self.content_searching()
            && let Some(entries) = self.source_entries()
        {
            self.awaited.disarm_hidden_renames(|name| {
                entries.iter().any(|e| &e.name == name) && !view.iter().any(|e| &e.name == name)
            });
        }
    }

    pub(super) fn on_filter_event(
        &mut self,
        _: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Changed => {
                self.take_typed_conditions(cx);
                let query = self.box_query(cx);
                if query != self.query {
                    self.query = query;
                    self.panel.strip_open = false;
                    self.panel.menu = None;
                    self.on_query_changed(cx);
                }
            }
            InputEvent::Confirm => {
                // In the empty box: into the search panel, so the scope and filters are reached
                // without Tab stopping there (#795).
                if self.query.is_empty() && self.filter_input.read(cx).text().is_empty() {
                    self.enter_panel(window, cx);
                    return;
                }
                // On "Similar results": opens or closes them.
                if self.similar_focused() {
                    self.toggle_similar(cx);
                    return;
                }
                // Enter opens the item under the cursor, or the first one if there's no cursor.
                let ix = if self.search.mode {
                    self.search.cursor
                } else {
                    self.cursor
                }
                .unwrap_or(0);
                if ix < self.list_len() {
                    // A folder opens in the list: the cursor goes there, as with a click, so the
                    // search box doesn't stay focused and pop its options open (#76). So may a
                    // shortcut, which opens its folder here too.
                    let shortcut =
                        |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
                    if self
                        .path_at(ix)
                        .is_some_and(|(path, is_dir)| is_dir || shortcut(&path))
                    {
                        window.focus(&self.list_focus, cx);
                    }
                    self.open_index(ix, cx);
                }
            }
            InputEvent::Cancel => {
                if self.close_footer_view_menu(Some(window), cx) {
                    return;
                }
                // The search box in the path box (tabs in the title bar): Esc empties it first and
                // keeps it, as a query keeps it there; Esc in the empty box brings the path back.
                if self.display.search_in_path && self.search_held() {
                    self.reset_filter(cx);
                    cx.notify();
                    return;
                }
                self.reset_filter(cx);
                window.focus(&self.list_focus, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn on_query_changed(&mut self, cx: &mut Context<Self>) {
        // Typed over a search that waited for its folder: this is the one now.
        self.search.kept = None;
        // The first character: the scope chosen with the box empty starts searching (#795).
        if let Some(scope) = self.search.waiting
            && !self.nothing_to_search()
        {
            self.set_scope(scope, cx);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
            return;
        }
        if self.search.mode {
            self.update_search(cx);
        } else {
            self.similar.unfocus();
            self.ensure_filtered(cx);
            self.resolve_cursor();
            self.scroll_to_top();
        }
        cx.notify();
    }

    /// Clears the filter text and leaves search mode. The shelf's list stays, whole again.
    pub(super) fn reset_filter(&mut self, cx: &mut Context<Self>) {
        let typed = !self.query.is_empty();
        if typed {
            self.filter_input
                .update(cx, |input, cx| input.set_text("", cx));
        }
        self.query.clear();
        self.filter_terms.clear();
        self.search.kept = None;
        // A scope still waiting for the first character goes too, with its "Search in this
        // folder" root.
        if self.search.waiting.take().is_some() {
            self.search.within = None;
            self.refresh_placeholders(&rust_i18n::locale(), cx);
        }
        if self.shows_shelf() {
            if typed {
                self.update_search(cx);
            }
            return;
        }
        self.set_search_mode(false, cx);
        self.ensure_filtered(cx);
    }

    /// Input placeholders. They're set at creation, so reset them when the language or search mode
    /// changes.
    pub(super) fn refresh_placeholders(&mut self, locale: &str, cx: &mut Context<Self>) {
        let filter = self.filter_placeholder(locale, false, cx);
        // The next frame fits it to the box's width again.
        self.reset_placeholder_fit();
        let path = t!("path.placeholder", locale = locale).to_string();
        self.filter_input
            .update(cx, |input, cx| input.set_placeholder(filter, cx));
        self.path_bar
            .input
            .update(cx, |input, cx| input.set_placeholder(path, cx));
        self.refresh_pane_filter_placeholder(locale, cx);
    }

    pub(crate) fn focus_filter(
        &mut self,
        _: &FocusFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Already in the box while searching subfolders or this PC (Ctrl+K, Ctrl+Shift+F): Ctrl+F
        // goes back to this folder, the typed text kept (#388).
        let in_box = self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if in_box && self.scope() != scope::Scope::Here {
            self.set_scope(scope::Scope::Here, cx);
        }
        self.enter_search_box(in_box, window, cx);
    }

    /// Which scope an empty search box opens on, the one decision every way into the box shares
    /// (Ctrl+F, F6, the magnifier, a click on the box): the setting's (#513, #896), unless the box
    /// is being typed in already (`in_box`) or holds a query or a scope, which stay.
    pub(crate) fn scope_on_entering(&self, in_box: bool, cx: &gpui::App) -> Option<scope::Scope> {
        if in_box
            || self.scope() != scope::Scope::Here
            || !self.query.is_empty()
            || !self.filter_terms.is_empty()
        {
            return None;
        }
        let wanted = SettingsStore::try_global(cx)?
            .read(cx)
            .settings
            .search_default;
        (wanted != scope::Scope::Here).then_some(wanted)
    }

    /// Puts the keyboard in the search box, on the scope [`Self::scope_on_entering`] picks.
    /// `in_box`: the box was being typed in before this.
    pub(crate) fn enter_search_box(
        &mut self,
        in_box: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(wanted) = self.scope_on_entering(in_box, cx) {
            self.set_scope(wanted, cx);
        }
        self.focus_filter_input(window, cx);
    }

    pub(crate) fn focus_search(
        &mut self,
        _: &FocusSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scope(scope::Scope::Subfolders, cx);
        self.focus_filter_input(window, cx);
    }

    pub(crate) fn focus_computer_search(
        &mut self,
        _: &FocusComputerSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scope(scope::Scope::Computer, cx);
        self.focus_filter_input(window, cx);
    }

    pub(super) fn toggle_search_mode(
        &mut self,
        _: &ToggleSearchMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = if self.scope() == scope::Scope::Here {
            scope::Scope::Subfolders
        } else {
            scope::Scope::Here
        };
        self.set_scope(next, cx);
        self.focus_filter_input(window, cx);
    }

    pub(super) fn focus_filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_footer_view_menu(None, cx);
        self.panel.dismissed = false;
        self.filter_input.update(cx, TextInput::select_all_text);
        let focus = self.filter_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Down in the filter box: focus the list and select the first item (or keep the cursor).
    pub(super) fn filter_to_list(
        &mut self,
        _: &SelectNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        if self.similar_focused() {
            cx.notify();
            return;
        }
        let ix = if self.search.mode {
            self.search.cursor
        } else {
            self.cursor
        }
        .unwrap_or(0);
        self.select_index(ix, cx);
    }
}

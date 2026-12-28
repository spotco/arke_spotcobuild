// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Pane footer controls (#377): per-pane folder and file visibility toggles with eligible item
//! counts, and an upward view-mode flyout anchored to the trailing edge of the pane status row.
//!
//! - Category toggles (`show_folders`, `show_files`) belong to each `Explorer` pane (default on)
//!   and compose with existing text/facet filtering, search results, hidden/system visibility
//!   rules, and sorting without extra filesystem or network reads.
//! - Counts always show eligible folders and files from the already-loaded listing *before*
//!   applying these two toggles, so turning a category off still shows how many items turning it
//!   back on will reveal.
//! - The view-mode trigger shows the active view mode and opens an upward flyout anchored above
//!   it offering Arke's existing view modes (Details, List, Columns, Photos, and Icons size
//!   variants) via Arke's existing view commands.

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::Arc;

use arke_core::format::format_count;
use arke_core::{Entry, Gen, SearchResults};
use gpui::{
    AnyElement, App, ClickEvent, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Window, anchored, deferred, div, point, prelude::*, px, svg,
};
use rust_i18n::t;

use super::{
    Explorer, IconSize, ViewColumns, ViewDetails, ViewIcons, ViewIconsExtraLarge, ViewIconsMedium,
    ViewIconsSmall, ViewList, ViewMode, ViewPhotos,
};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::components::{Button, ButtonVariant, MenuRow};
use crate::theme::{self, UiFont as _};

/// Width of the upward view-mode flyout menu.
fn flyout_w() -> Pixels {
    theme::width_for_text(210.)
}

/// Pane width below which the footer view-mode trigger hides its text label to stay compact in
/// narrow or split panes.
fn compact_trigger_w() -> Pixels {
    theme::width_for_text(440.)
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

/// Per-pane footer state: folder/file visibility toggles, cached filtered list, and the upward
/// view-mode flyout.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent folder/file toggles and flyout open/keyboard flags"
)]
pub(crate) struct PaneFooter {
    pub(crate) show_folders: bool,
    pub(crate) show_files: bool,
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
    pub(super) fn new(cx: &mut Context<Explorer>) -> Self {
        Self {
            show_folders: true,
            show_files: true,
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

    /// Restores keyboard focus to `list_focus` if a closed footer flyout or cancelled hidden
    /// rename left focus stranded on an unmounted `FocusHandle`.
    pub(super) fn restore_orphaned_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.footer.view_menu_open && self.footer.view_menu_focus.is_focused(window) {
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
        let compact =
            self.measured.paper_width > px(0.) && self.measured.paper_width < compact_trigger_w();
        let view_trigger =
            (!self.search.mode).then(|| self.render_view_trigger(compact, window, cx));
        if counts.is_none() && view_trigger.is_none() {
            return None;
        }

        let folders_item = counts.map(|(folders, _)| {
            let active = self.footer.show_folders;
            let count_text = format_count(folders);
            let tip = if active {
                t!("footer.folders_shown", count = count_text)
            } else {
                t!("footer.folders_hidden", count = count_text)
            }
            .into_owned();
            let weak = cx.entity().downgrade();
            Self::render_category_item(
                "footer-toggle-folders",
                Icon::Folder,
                count_text,
                active,
                tip,
                cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_show_folders(cx)),
                move |_, cx| {
                    let _ = weak.update(cx, Self::toggle_show_folders);
                },
            )
        });

        let files_item = counts.map(|(_, files)| {
            let active = self.footer.show_files;
            let count_text = format_count(files);
            let tip = if active {
                t!("footer.files_shown", count = count_text)
            } else {
                t!("footer.files_hidden", count = count_text)
            }
            .into_owned();
            let weak = cx.entity().downgrade();
            Self::render_category_item(
                "footer-toggle-files",
                Icon::PageLine,
                count_text,
                active,
                tip,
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
                .children(view_trigger)
                .into_any_element(),
        )
    }

    fn render_category_item(
        id: &'static str,
        icon: Icon,
        count: String,
        active: bool,
        tip: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_a11y_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let icon_color = if active {
            theme::text_muted()
        } else {
            theme::text_subtle()
        };
        let label = tip.clone();
        div()
            .id(id)
            .debug_selector(|| id.to_owned())
            .a11y(gpui::Role::Button, label)
            .aria_toggled(crate::a11y::toggled(active))
            .a11y_on_click(on_a11y_click)
            .h(theme::s_20())
            .px(theme::s_4())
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
            .tooltip(crate::workspace::tooltip(tip))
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.footer.view_menu_open;
        let mode_label = active_view_label(self.view_mode);
        let tip = t!("footer.view_mode_tip", mode = mode_label).into_owned();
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
            .a11y_button(tip.clone())
            .a11y_open_close(open, cx.entity().downgrade(), |this, window, cx| {
                this.toggle_footer_view_menu(true, window, cx);
            })
            .h(theme::s_20())
            .px(theme::s_4())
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

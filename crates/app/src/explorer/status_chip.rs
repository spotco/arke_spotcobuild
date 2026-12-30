// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The status row (#528): the folder's item count and, with a selection, how many are selected
//! and their size, in a thin row along the bottom of each pane's paper, like File Explorer's
//! status bar. It used to be in the pane row, where it took room from the path bar.
//!
//! - A row of its own under the list (and the preview pane beside it), so it never covers a row:
//!   the list ends above it. Each pane of a split tab has its own; it doesn't reach the sidebar.
//! - Quiet: small subtle text on the paper itself, starting where the Name column does; on the
//!   right only the tags' corner (`tagging/list.rs`, #312), which a right click on the row turns
//!   off. Only spacing sets it off from the list: a hairline sat right under the list's sideways
//!   scrollbar and looked cramped, in a split pane most of all. It has no background, so the
//!   paper's rounded bottom corners stay as they are.
//! - The size is what the selection's totals already know (`selection_totals.rs`): files, and
//!   folders once their size has been computed; nothing is computed for it. Where the list
//!   doesn't work out folder sizes, it says how many selected folders that leaves out, with
//!   "Calculate size" after it, which works out just those (#991, `asked_sizes.rs`).
//! - With one item selected the row adds when it was modified and created, from the same totals.
//! - A click on the item count shows the folder's own size after it (`status_total.rs`, #775),
//!   another click hides it again.
//! - Settings › Browsing hides it and the list takes the room. Screen readers still find
//!   the counts then, in a status line of no size. The tags' corner stays where it is: in the
//!   blank strip between the files and the scrollbar, or where the files reach the pane's edge or
//!   more than the pile shows, in a thin row of its own ([`Explorer::corner_beside`]). It never
//!   covers a file.

use arke_core::format::{format_count, format_size_compact};
use gpui::{
    AnyElement, App, ClickEvent, Context, MouseButton, MouseDownEvent, Pixels, Window, div,
    prelude::*,
};
use rust_i18n::t;

use super::Explorer;
use crate::a11y::A11yExt as _;
use crate::theme;

/// Formats selected file/folder counts and optional total size as e.g.
/// `"6 files, 5.5KB"`, `"6 folders, 6.2MB"`, or `"6 files, 5 folders, 6.7MB"`.
fn format_selection_summary(
    files: usize,
    folders: usize,
    size: Option<u64>,
    calculating: bool,
) -> Option<String> {
    if files == 0 && folders == 0 {
        return None;
    }
    let mut parts: Vec<String> = Vec::with_capacity(4);
    if files > 0 {
        parts.push(tn!("props.n_files", files).into_owned());
    }
    if folders > 0 {
        parts.push(tn!("props.n_folders", folders).into_owned());
    }
    if let Some(bytes) = size {
        parts.push(format_size_compact(bytes));
    }
    if calculating {
        parts.push(t!("props.calculating").into_owned());
    }
    Some(parts.join(", "))
}

impl Explorer {
    /// What the row says: the folder's or the search's info ("6 items"), and with a selection
    /// "1 file, 12B". `None` where no list is shown for it to count (a folder that failed to
    /// open, an empty disc).
    fn status_texts(&self, cx: &App) -> Option<(String, Option<String>)> {
        let blank_disc = !self.search.mode
            && self.blank_disc.is_some()
            && self.base_view().is_none_or(|entries| entries.is_empty());
        if (!self.search.mode && self.failed.is_some()) || blank_disc {
            return None;
        }
        // The folder's size follows the count once it was asked for (`status_total.rs`).
        let mut parts = self.info_parts(cx);
        parts.extend(self.status_total_parts());
        let info = parts.join(" · ");
        let selection = self.chip_selection_text();
        (!info.is_empty() || selection.is_some()).then_some((info, selection))
    }

    /// Active status indicators rendered beside the bottom-left pane filter when relevant
    /// (subfolders scanning, truncation cap, active content search, cached/loading status, or
    /// explicitly enabled "Show folder size"). Empty at normal idle rest so the status strip
    /// stays clean.
    pub(crate) fn footer_status_info(&self, _cx: &App) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(entries) = self.source_entries().filter(|_| !self.show_loading) {
            if self.subfolders_scanning() {
                parts.push(t!("footer.subfolders_scanning").into_owned());
            } else if self.subfolders_truncated() {
                parts.push(
                    t!(
                        "footer.subfolders_truncated",
                        count = format_count(entries.len())
                    )
                    .into_owned(),
                );
            }
            if self.is_filtering() {
                parts.extend(self.content_info());
            }
            if self.showing_cached {
                parts.push(if self.error.is_some() {
                    t!("info.cached_offline").into_owned()
                } else {
                    t!("info.cached_refreshing").into_owned()
                });
            }
        }
        if self.pending.is_some() {
            parts.push(
                self.held_up_text()
                    .unwrap_or_else(|| t!("info.loading").into_owned()),
            );
        }
        parts.extend(self.status_total_parts());
        parts.join(" · ")
    }

    /// Selected items summary next to the pane filter: `"6 files, 5.5KB"`, `"6 folders, 6.2MB"`,
    /// or `"6 files, 5 folders, 6.7MB"`; `None` when nothing is selected.
    fn chip_selection_text(&self) -> Option<String> {
        if self.search.mode {
            if !self.search_pick.picked || self.search_pick.selection.is_empty() {
                return None;
            }
            let results = self.search.results.as_ref()?;
            let mut files = 0usize;
            let mut folders = 0usize;
            let mut size = 0u64;
            for hit in results
                .hits
                .iter()
                .filter(|hit| self.search_pick.selection.contains(&hit.rel))
            {
                if hit.entry.is_dir_like() {
                    folders += 1;
                } else {
                    files += 1;
                    size += hit.entry.size;
                }
            }
            let known_size = (files > 0).then_some(size);
            return format_selection_summary(files, folders, known_size, false);
        }
        let count = self.selection.len();
        if count == 0 {
            return None;
        }
        if let Some(totals) = self.selection_totals() {
            return format_selection_summary(
                totals.files,
                totals.dirs,
                totals.size,
                totals.asked_dirs_computing > 0 || totals.computing_dirs > 0,
            );
        }
        Some(t!("sel.count", count = format_count(count)).into_owned())
    }

    /// The status row along the bottom of the paper, under the list. Always drawn while the
    /// setting is on and a list is shown, also while it has nothing to say yet, so the list
    /// doesn't change height as a folder loads. With the setting off, only a status line for
    /// screen readers.
    #[expect(clippy::too_many_lines, reason = "the row's parts, from left to right")]
    pub(super) fn render_status_row(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.pane.split && !self.pane.active {
            return None;
        }
        let texts = self.status_texts(cx);
        let spoken = crate::a11y::active()
            .then(|| {
                texts
                    .as_ref()
                    .map(|(info, selection)| join(info, selection.as_deref(), ", "))
            })
            .flatten();
        if !self.display.status_chip {
            let spoken = spoken.map(|spoken| {
                div()
                    .id("status-row-a11y")
                    .a11y(gpui::Role::Status, spoken)
                    .absolute()
                    .size_0()
            });
            let corner = self.render_tag_corner_alone(window, cx);
            if spoken.is_none() && corner.is_none() {
                return None;
            }
            return Some(
                div()
                    .flex_none()
                    .children(spoken)
                    .children(corner)
                    .into_any_element(),
            );
        }
        if !self.search.mode && self.failed.is_some() {
            return None;
        }
        let (_, selection) = texts.unwrap_or_default();
        let pane_filter = self.render_pane_filter(window, cx);
        let has_pane_filter = pane_filter.is_some();
        // Next to the bottom-left pane filter, keep the strip clean at normal idle rest while
        // still surfacing active/important indicators (scanning, truncation, content search,
        // cached/loading, or explicit Show folder size). In search mode (where the pane filter is
        // absent), keep full search match info.
        let info = if has_pane_filter {
            self.footer_status_info(cx)
        } else {
            let mut parts = self.info_parts(cx);
            parts.extend(self.status_total_parts());
            parts.join(" · ")
        };
        let compact = self.footer_compact();
        let ultra_compact = self.footer_ultra_compact();
        let filter_expanded = self.pane_filter_expanded(window, cx);
        let corner = (!filter_expanded)
            .then(|| self.render_tag_corner(window, cx))
            .flatten();
        let controls = (!filter_expanded)
            .then(|| self.render_footer_controls(window, cx))
            .flatten();
        let has_trailing = corner.is_some() || controls.is_some();
        // A click on the count (when pane filter is absent) or on the visible folder size toggles
        // the folder's size; avoid attaching the folder-size action/tooltip to unrelated active
        // status indicators (scanning, truncation, content search, cached/loading).
        let can_toggle_size =
            self.status_total_available() && (!has_pane_filter || self.status_total_shown());
        let toggle = can_toggle_size.then(|| {
            (
                cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_status_total(cx)),
                if self.status_total_shown() {
                    t!("info.size_hide")
                } else {
                    t!("info.size_show")
                },
            )
        });
        let info_el = (!ultra_compact && !info.is_empty()).then(|| {
            div()
                .id("status-row-count")
                .debug_selector(|| "status-row-info".to_owned())
                // In search mode (no pane filter), keep the match count whole and let selection
                // truncate first. Beside the pane filter, give selection priority and let
                // secondary status info truncate cleanly on narrow panes.
                .when(!has_pane_filter && selection.is_some(), gpui::Styled::flex_shrink_0)
                .when(has_pane_filter || selection.is_none(), gpui::Styled::min_w_0)
                .truncate()
                .when_some(toggle, |d, (on_click, hint)| {
                    d.cursor_pointer()
                        .on_click(on_click)
                        .tooltip(crate::workspace::tooltip(hint))
                })
                .child(info)
                .into_any_element()
        });
        let selection_el = selection.filter(|_| !ultra_compact).map(|selection| {
            // In a narrow pane it is cut short, not the trailing controls pushed out.
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(theme::s_8())
                .child(
                    div()
                        .debug_selector(|| "status-row-selection".to_owned())
                        .min_w_0()
                        .truncate()
                        .child(selection),
                )
                // Selected folders with no size: worked out on a click (#991).
                .when(self.offers_selected_sizes(), |d| {
                    d.child(
                        div()
                            .id("status-row-calculate")
                            .debug_selector(|| "status-row-calculate".to_owned())
                            .a11y(gpui::Role::Button, t!("sel.calculate_size"))
                            .cursor_pointer()
                            .text_color(theme::text_muted())
                            .underline()
                            .hover(|s| s.text_color(theme::text()))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.calculate_selected_sizes(cx);
                            }))
                            .child(t!("sel.calculate_size")),
                    )
                })
                .into_any_element()
        });
        Some(
            div()
                .id("status-row")
                .debug_selector(|| "status-row".to_owned())
                .a11y_lazy(gpui::Role::Status, move || spoken.unwrap_or_default())
                .flex_none()
                .h(theme::s_24())
                .flex()
                .items_center()
                .gap(if ultra_compact {
                    theme::s_2()
                } else if compact {
                    theme::s_4()
                } else {
                    theme::s_8()
                })
                // Align with the list's left inset (and tighten further in ultra-narrow panes so
                // trailing footer controls never clip off-screen).
                .pl(if ultra_compact {
                    theme::s_4()
                } else {
                    theme::list_inset()
                })
                .pr(if ultra_compact {
                    theme::s_4()
                } else if has_trailing || filter_expanded {
                    theme::s_8()
                } else {
                    theme::s_16()
                })
                .overflow_hidden()
                .text_size(theme::fs_12())
                .text_color(theme::text_subtle())
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_status_menu(event.position, window, cx);
                        // Else the list takes the keyboard from the menu.
                        window.prevent_default();
                    }),
                )
                .children(pane_filter)
                .when(!filter_expanded, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .map(|d| {
                                if has_pane_filter {
                                    d.children(selection_el).children(info_el)
                                } else {
                                    d.children(info_el).children(selection_el)
                                }
                            }),
                    )
                })
                .when(has_trailing, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(if ultra_compact {
                                theme::s_2()
                            } else {
                                theme::s_4()
                            })
                            .children(corner)
                            .children(controls),
                    )
                })
                .into_any_element(),
        )
    }

    /// The tags' corner with the row hidden, where the row had it.
    fn render_tag_corner_alone(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let corner = self.render_tag_corner(window, cx)?;
        let beside = self.corner_beside(cx);
        let me = cx.weak_entity();
        Some(
            div()
                .debug_selector(|| "tag-corner-alone".to_owned())
                .h(theme::s_24())
                .flex()
                .items_center()
                .justify_end()
                .map(|d| {
                    if beside {
                        // Clear of the scrollbar, whose end can still be taken hold of.
                        d.absolute()
                            .bottom_0()
                            .right(theme::s_8())
                            .block_mouse_except_scroll()
                    } else {
                        d.pr(theme::s_8())
                    }
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_status_menu(event.position, window, cx);
                        window.prevent_default();
                    }),
                )
                .child(corner)
                // Whether the columns are wider than the pane is known once they are laid out.
                .child(
                    gpui::canvas(
                        move |_, window, cx| {
                            let now = me.upgrade().map(|me| me.read(cx).corner_beside(cx));
                            if now.is_some_and(|now| now != beside) {
                                crate::redraw::after_this_frame(window);
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .size_0(),
                ),
        )
    }

    /// Whether the tags' corner, with the row hidden, fits in the strip kept blank between the
    /// files and the scrollbar: only the pile does, and not where what scrolls sideways goes
    /// through that strip.
    fn corner_beside(&self, cx: &App) -> bool {
        !(self.tags_pinned()
            || super::tagging::carried(cx).is_some()
            || self.flow_active()
            || self.columns_active()
            || self.finger_scrolls(gpui::Axis::Horizontal))
    }

    /// How much wider the icon grid and the photo wall keep that strip for it, which is then as
    /// wide as beside the Details rows. Whatever the corner shows, so tiles don't move with it.
    pub(super) fn tag_corner_reserve(&self, cx: &App) -> Pixels {
        if self.display.status_chip || !self.tag_corner_shown(cx) {
            return Pixels::ZERO;
        }
        // Keep the trailing corner clear even when `list_inset()` is tightened below 20 px.
        let inset_delta = (theme::s_20() - theme::list_inset()).max(Pixels::ZERO);
        inset_delta + theme::s_8() + super::layout::list_gutter()
            - super::view::list::scrollbar_gutter()
    }

    /// Whether the row offers to work out the selected folders' size (`asked_sizes.rs`).
    fn offers_selected_sizes(&self) -> bool {
        !self.search.mode && self.selection_totals().is_some_and(|t| t.unsized_dirs > 0)
    }

    /// The row's text as a screen reader reads it ("6 items, 1 selected · 12 B"), for the
    /// window's status bar (`workspace/render.rs`), also while the row is hidden.
    pub(crate) fn status_line(&self, cx: &App) -> Option<String> {
        self.status_texts(cx)
            .map(|(info, selection)| join(&info, selection.as_deref(), ", "))
    }
}

/// The info and the selection's text on one line, `sep` between them.
fn join(info: &str, selection: Option<&str>, sep: &str) -> String {
    match selection {
        Some(selection) if !info.is_empty() => format!("{info}{sep}{selection}"),
        Some(selection) => selection.to_owned(),
        None => info.to_owned(),
    }
}

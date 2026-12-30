// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The tab list's rows (the strip on top draws them too): a tab, its halves and buttons,
//! the buttons of the Tabs heading, and a tab dropped past the last.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, Div, MouseButton, MouseDownEvent, Pixels,
    Stateful, Window, canvas, div, prelude::*, px,
};
use rust_i18n::t;

use super::{PaneTabGroup, Sidebar, SidebarAction, TabRow, beside_look, here_layer, here_look};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::components::{IconButton, IconButtonSize};
use crate::explorer::TakesDrops as _;
use crate::theme;
use crate::workspace::dock::DockLeafId;
use crate::workspace::{DraggedTab, TooltipBelowExt as _, Workspace};

/// How many tabs the list keeps room for when the tabs lead the sidebar and the line under them
/// wasn't dragged.
const TABS_LEAD_ROWS: usize = 5;

/// Sidebar keyboard cursor key for tab `tab_id` (`sidebar_keys.rs`).
pub(in crate::workspace) fn sidebar_tab_key(tab_id: u64) -> gpui::SharedString {
    gpui::SharedString::from(format!("sidebar-tab-{tab_id}"))
}

impl Sidebar {
    /// The active tab is scrolled into view in the vertical tab list each time it changes (opened,
    /// switched to with keys), and again when the list changes height. Only as far as needed: a
    /// tab already in view stays where it is. Uses last frame's layout, like the tab strip on top.
    pub(super) fn reveal_tab(&self, active_id: u64, active: usize) {
        let scroll = &self.tabs_scroll;
        let height = scroll.bounds().size.height;
        if height <= px(0.) {
            self.frame_wanted.set(true);
            return;
        }
        let reveal = (active_id, active, height);
        if self.tabs_revealed.get() == Some(reveal) {
            return;
        }
        // When keyboard navigation is on a sidebar tab (`Ctrl+`` / arrows), `reveal_row` owns
        // scrolling `tabs_scroll` so the focused tab stays vertically centered.
        let key_on_tab = self.keys.focused.get()
            && self
                .keys
                .cursor
                .borrow()
                .as_deref()
                .is_some_and(|k| k.starts_with("sidebar-tab-"));
        if key_on_tab {
            self.tabs_revealed.set(Some(reveal));
            return;
        }
        // Vertically center the active tab in `tabs_scroll`, while keeping the owning pane group
        // header (`active - 1`) visible when `active` is the first tab in its pane group.
        let is_first_in_group = {
            let mut row = 0usize;
            let mut first = false;
            for group in &self.props.tabs.groups {
                if !group.tabs.is_empty() && row + 1 == active {
                    first = true;
                    break;
                }
                row += 1 + group.tabs.len();
            }
            first
        };
        if let Some(item_bounds) = scroll.bounds_for_item(active) {
            self.tabs_revealed.set(Some(reveal));
            let view = scroll.bounds();
            let offset = scroll.offset();
            // `bounds_for_item` returns unscrolled layout coordinates (unlike `canvas`), so
            // `view.center().y - item_bounds.center().y` is the absolute target `offset.y`.
            let mut target_y = view.center().y - item_bounds.center().y;
            if is_first_in_group
                && let Some(head_bounds) = active
                    .checked_sub(1)
                    .and_then(|h| scroll.bounds_for_item(h))
            {
                let head_top_after = head_bounds.top() + target_y;
                if head_top_after < view.top() {
                    target_y += view.top() - head_top_after;
                }
            }
            let y = target_y.min(px(0.)).max(-scroll.max_offset().y);
            scroll.set_offset(gpui::point(offset.x, y));
        } else {
            // Just opened, so not laid out yet: once more next frame (the list is drawn, so it
            // will be, and this doesn't repeat).
            self.frame_wanted.set(true);
        }
    }

    /// Total row count rendered in the sidebar's pane-grouped Tabs list (pane headers + tabs).
    pub(super) fn sidebar_tab_row_count(&self) -> usize {
        self.props
            .tabs
            .groups
            .iter()
            .map(|g| 1 + g.tabs.len())
            .sum()
    }

    /// Drawn after the list and the space under it: checks whether the room given to the tab list
    /// changed `end_strip_least`, and asks for one more frame if so.
    pub(super) fn room_check(&self) -> AnyElement {
        let count = self.sidebar_tab_row_count();
        let layout = Rc::clone(&self.props.tabs.layout);
        let least = Self::end_strip_least(count, layout.borrow().list_room());
        canvas(
            move |_, window, _| {
                let room = layout.borrow().list_room();
                if Self::end_strip_least(count, room) != least {
                    window.request_animation_frame();
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    /// The least height of the space under the last tab (`tab-list-end`, #1631): a strip to drop
    /// a tab on while there is room to spare, none once the tabs scroll, where it only cut the
    /// last tab short. Decided from the tabs' own height against the `room` (what
    /// `TabLayoutCache::list_room` says, the same with the strip or without), so it doesn't
    /// change its own answer.
    pub(super) fn end_strip_least(count: usize, room: Option<Pixels>) -> Pixels {
        let pitch = theme::h_row_side() + theme::s_2();
        match room {
            Some(room) if pitch * count as f32 > room - theme::s_32() => px(0.),
            _ => theme::s_32(),
        }
    }
}

impl Workspace {
    /// Minimum height the vertical tab list keeps when the sidebar runs out of room: always
    /// stays a vertically scrollable list (at least two rows when multiple rows exist) instead of
    /// collapsing into a card stack.
    pub(super) fn tab_list_min_height(tabs: usize) -> Pixels {
        let pitch = theme::h_row_side() + theme::s_2();
        match tabs {
            0 => px(0.),
            1 => pitch,
            _ => pitch * 2.,
        }
    }

    /// Height the tab list keeps with the tabs first in the sidebar and its line not dragged: up
    /// to [`TABS_LEAD_ROWS`] tabs, so the sections below them don't squeeze the list to three
    /// rows (#1866).
    pub(super) fn tab_lead_min_height(tabs: usize) -> Pixels {
        let rows = (theme::h_row_side() + theme::s_2()) * tabs.min(TABS_LEAD_ROWS) as f32;
        Self::tab_list_min_height(tabs).max(rows)
    }

    /// Drops a tab onto empty space in the sidebar tab list: moves it to the end of its owning
    /// docked leaf (keeping `self.dock` and `self.tabs` synchronized).
    pub(in crate::workspace) fn drop_tab_at_end(
        &mut self,
        dragged: &DraggedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_drag.clear_dock();
        let from = self.tab_drag.tab.take().unwrap_or(dragged.ix);
        self.tab_drag.tabs_origin = None;
        if let Some(tab_id) = self.tabs.get(from).map(|t| t.id) {
            let leaf = self
                .dock
                .leaf_of_tab(tab_id)
                .unwrap_or(self.dock.active_leaf);
            self.move_tab_to_dock_leaf(tab_id, leaf, None, window, cx);
        }
    }
}

impl Sidebar {
    /// "+" in the Tabs heading, beside the workspaces and layout buttons: Ctrl+T's "go to" (#301).
    /// It used to be a row of its own above the tabs.
    pub(super) fn new_tab_button(&self, cx: &gpui::App) -> Stateful<Div> {
        let (name, command) = crate::workspace::palette_overlay::new_tab_button_hint(cx);
        let tip = crate::commands::with_key(&name, command, cx);
        IconButton::new("new-tab", Icon::Plus, name)
            .size(IconButtonSize::Compact)
            .icon_color(theme::text_subtle())
            .into_div()
            .when_some(crate::commands::key_now(command, cx), |d, key| {
                d.aria_keyshortcuts(key)
            })
            .on_click(self.on_window(|this, _: &ClickEvent, window, cx| {
                this.open_new_tab_from_button(window, cx);
            }))
            .tooltip_below(tip)
    }

    /// The folder's own icon of each side of `tab` (#1176), as its favorite has it (#274): asked
    /// of the same cache each frame the tab is drawn, which reads it in the background. `None`
    /// under a page, in an archive, off the local disks, or until it is in.
    pub(in crate::workspace) fn tab_icons(
        &self,
        tab: &TabRow,
        cx: &mut Context<Self>,
    ) -> Vec<Option<Arc<gpui::RenderImage>>> {
        let asked: Vec<Option<&Path>> = tab
            .folders
            .iter()
            .zip(&tab.archives)
            .map(|(folder, archive)| folder.as_deref().filter(|_| archive.is_none()))
            .collect();
        if asked.iter().all(Option::is_none) {
            return vec![None; asked.len()];
        }
        let owner = cx.entity_id();
        let paths = asked.iter().flatten().copied();
        let mut found = self
            .folder_icons(owner, paths, theme::icon(), cx)
            .into_iter();
        asked
            .iter()
            .map(|folder| folder.and_then(|_| found.next().flatten()))
            .collect()
    }

    /// What side `pane` of `tab` is drawn with: its folder's own icon (`custom`), else the icon
    /// of a folder or of an archive.
    pub(in crate::workspace) fn tab_icon(
        tab: &TabRow,
        pane: usize,
        custom: Option<Arc<gpui::RenderImage>>,
    ) -> AnyElement {
        match custom {
            Some(image) => crate::explorer::file_icon(image, theme::icon()),
            None => tab.folder_icon(pane),
        }
    }

    /// Dual-pane tab: one row split in half, the active half tinted; clicking a half focuses that
    /// pane. The row is as tall as any other (#2394), so a half is a small control's height, or
    /// the row's where that is lower (compact density).
    fn tab_halves(
        &self,
        ix: usize,
        row_h: Pixels,
        active_pane: Option<usize>,
        tab: &TabRow,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut icons = self.tab_icons(tab, cx).into_iter();
        tab.titles
            .iter()
            .cloned()
            .enumerate()
            .map(|(pane, title)| {
                let icon = Self::tab_icon(tab, pane, icons.next().flatten());
                div()
                    .id(("tab-half", ix * 2 + pane))
                    .debug_selector(move || format!("tab-half-{ix}-{pane}"))
                    .flex_1()
                    .min_w_0()
                    .h(theme::h_ctl_sm().min(row_h))
                    // The tab's own 4 px and this 4 make the 8 a single tab's icon starts at, so the
                    // folder icons of the two line up (#1504).
                    .pl(theme::s_4())
                    .pr(theme::s_6())
                    .flex()
                    .items_center()
                    .gap(theme::s_6())
                    .rounded(theme::r_4())
                    .when(active_pane == Some(pane), |d| d.bg(theme::signal_wash()))
                    .child(icon)
                    .child(div().min_w_0().truncate().child(title))
                    .on_click(self.on_window(move |this, e: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.tab_clicked(ix, Some(pane), e.click_count(), window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn tab_pin_button(&self, ix: usize) -> Stateful<Div> {
        IconButton::new(
            ("tab-pin", ix),
            Icon::Pin,
            t!("sidebar.unpin_tab").into_owned(),
        )
        .size(IconButtonSize::Small)
        .icon_color(theme::text_subtle())
        .tooltip(crate::workspace::tooltip(
            t!("sidebar.unpin_tab").to_string(),
        ))
        .on_click(self.on_window(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.toggle_pin(ix, cx);
        }))
        .into_div()
        .flex_none()
        .debug_selector(move || format!("tab-pin-{ix}"))
    }

    fn tab_close_button(&self, ix: usize) -> Stateful<Div> {
        IconButton::new(("tab-close", ix), Icon::Close, t!("sidebar.close_tab").into_owned())
            .size(IconButtonSize::Small)
            .icon_color(theme::text_subtle())
            // Every icon-only button says what it does, as the pin beside it does.
            .tooltip(crate::workspace::tooltip(
                t!("sidebar.close_tab").to_string(),
            ))
            .on_click(self.on_window(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                // The next tab comes under the pointer: a second click there isn't a double
                // click on it (#471).
                this.tab_drag.clicked = None;
                this.close_tab_with_mouse(ix, window, cx);
            }))
            .into_div()
            .flex_none()
            .debug_selector(move || format!("tab-close-{ix}"))
    }

    /// What a press on tab `ix` does, wherever on it: go to it, close it (middle button) or open
    /// its menu.
    fn tab_presses(&self, ix: usize, el: Stateful<Div>) -> Stateful<Div> {
        el.on_click(self.on_window(move |this, e: &ClickEvent, window, cx| {
            this.tab_clicked(ix, None, e.click_count(), window, cx);
        }))
        .on_mouse_down(
            MouseButton::Middle,
            self.on_window(move |this, _: &MouseDownEvent, window, cx| {
                this.close_tab_with_mouse(ix, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            self.on_window(move |this, e: &MouseDownEvent, _, cx| {
                let items = this.tab_menu(ix, cx);
                this.open_sidebar_menu(e.position, items, cx);
            }),
        )
    }

    /// One tab on the top horizontal tab strip (matching docked per-pane tab sizing). Always
    /// renders a visible, clickable close button (even when pinned or inactive) so tabs can never
    /// become unclosable.
    #[expect(
        clippy::too_many_lines,
        reason = "one tab's look, drag and menu together"
    )]
    pub(in crate::workspace) fn render_tab(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let tabs = &self.props.tabs;
        let Some(tab) = tabs.rows.get(ix) else {
            return div().into_any_element();
        };
        let active = ix == tabs.active;
        let beside = tabs.beside == Some(ix);
        let split = tab.is_split();
        let close_button = self.tab_close_button(ix);
        // The top strip's tabs keep `h_row()` uniformly (matching docked per-pane tabs).
        let row_h = theme::h_row();
        // Keyed by the tab's identity rather than its place: GPUI keeps the hover and tooltip
        // state per id, so a place-based id left a moved tab with the tooltip of the tab that
        // used to sit there.
        let row = div()
            .id(gpui::ElementId::from(("tab", tab.id)))
            .debug_selector(|| format!("tab-{ix}"))
            .h(row_h)
            .when(tab.pinned, |d| d.text_size(theme::fs_13()))
            .flex()
            .flex_none()
            .items_center()
            .gap(theme::s_4())
            .pl(if split { theme::s_4() } else { theme::s_8() })
            .pr(theme::s_6())
            .rounded(theme::r_8())
            .cursor_pointer()
            // Slides from the old position after a reorder (the offset is relative).
            .relative()
            // The active tab shares the paper surface with the list.
            .when(active, |d| {
                // Drawn by the tab once its highlight has travelled here (#605).
                let glide = &self.tabs_glide[usize::from(tabs.beside.is_some_and(|b| b < ix))];
                d.when(!glide.moving(), |d| d.child(here_layer()))
                    .child(glide.mark(here_look()))
                    .text_color(theme::text())
            })
            // The tab the other side shows, the same way, quieter: it isn't the one in use.
            .when(beside, |d| {
                let glide = &self.tabs_glide[usize::from(tabs.active < ix)];
                d.when(!glide.moving(), |d| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(theme::r_8())
                            .bg(beside_look().fill),
                    )
                })
                .child(glide.mark(beside_look()))
                .text_color(theme::text())
            })
            // Asked for again in the background (middle click): fades out from the accent color.
            .when_some(tab.flash, |d, serial| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(theme::r_8())
                        .with_animation(
                            ("tab-flash", serial as usize),
                            gpui::Animation::new(crate::motion::FLASH),
                            |el, t| el.bg(theme::blend(theme::signal_wash(), theme::clear(), t)),
                        ),
                )
            })
            .when(!active && !beside, |d| {
                d.text_color(theme::text_muted())
                    .hover(|s| s.bg(theme::wash()).text_color(theme::text()))
            })
            // Dragging another tab over this one reorders live (workspace/tabdrag.rs); dropping on the right half
            // of the content area opens it side by side. Files dropped on a tab go into its current folder (#32).
            .map(|d| {
                let place = self.tab_drop_place(ix, "strip");
                d.children(place.spring_bar(cx)).drop_target(place)
            })
            // A tab let go over the tabs: its slot takes it (`Self::tab_drag_shell`).
            .map(|d| self.tab_presses(ix, d));
        // Title on the drag preview; both sides for dual pane.
        let drag_title = tab.full_title();
        let workspace = self.workspace.clone();
        let row = row
            .a11y(gpui::Role::Tab, drag_title.clone())
            .aria_selected(active || beside)
            .when_some(
                tab.description(),
                gpui::StatefulInteractiveElement::aria_description,
            )
            .when_some(tab.hover_text(), |d, tip| {
                d.tooltip(crate::workspace::tooltip(tip))
            });
        let row = row.on_drag(
            DraggedTab {
                ix,
                title: drag_title,
                page: tab.page,
                root: tab.root(tab.active_pane).cloned(),
            },
            move |dragged, grab, _, cx| {
                let _ = workspace.update(cx, |ws, cx| {
                    ws.note_tabs_origin();
                    ws.tab_drag.tab = Some(dragged.ix);
                    if let Some(tab) = ws.tabs.get(dragged.ix) {
                        ws.tab_drag.tabs.lift(tab.id, grab);
                    }
                    cx.notify();
                });
                cx.new(|_| dragged.clone())
            },
        );
        let row = if split {
            let active_pane = active.then_some(tab.active_pane);
            row.children(self.tab_halves(ix, row_h, active_pane, tab, cx))
        } else {
            let title = tab.titles.first().cloned().unwrap_or_default();
            // Home, Settings and Recycle Bin use their own page icon.
            let icon = if let Some(icon) = tab.page {
                super::page_visual(icon)
            } else {
                let custom = self.tab_icons(tab, cx).into_iter().next().flatten();
                Self::tab_icon(tab, 0, custom)
            };
            // A pinned tab being renamed: the title is the box it is typed in.
            let title = match self.tab_rename_input(tab.id) {
                Some(input) => crate::place_names::rename_box(input),
                None => div()
                    .debug_selector(move || format!("tab-title-{ix}"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title)
                    .into_any_element(),
            };
            row.child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(theme::s_8())
                    .child(div().flex_none().child(icon))
                    .child(title),
            )
        };
        let row = row
            .when(tab.pinned, |d| d.child(self.tab_pin_button(ix)))
            .child(close_button);
        self.tab_drag_shell(ix, row)
    }

    /// Builds the flat list of pane group headers and indented tab rows for the sidebar's `Tabs`
    /// section, returning `(rows, active_row_index)` so `reveal_tab` can scroll the active tab
    /// into view cleanly.
    pub(super) fn render_sidebar_tab_rows(
        &self,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Option<usize>) {
        let mut rows = Vec::with_capacity(self.sidebar_tab_row_count());
        let mut active_row = None;
        for group in &self.props.tabs.groups {
            rows.push(self.render_pane_group_header(group, cx));
            for (pos, &ix) in group.tabs.iter().enumerate() {
                let is_leaf_active = group.active_tab == Some(ix);
                let is_last = pos + 1 >= group.tabs.len();
                if is_leaf_active && group.active_pane {
                    active_row = Some(rows.len());
                }
                rows.push(self.render_sidebar_tab(
                    group,
                    pos,
                    ix,
                    is_leaf_active,
                    true,
                    is_last,
                    cx,
                ));
            }
        }
        (rows, active_row)
    }

    /// Compact pane group header (`Pane 1`, `Pane 2`, ...) rendered above each pane's tabs in the
    /// sidebar. Clicking activates that pane; dropping a tab onto it moves the tab into that pane.
    fn render_pane_group_header(&self, group: &PaneTabGroup, cx: &mut Context<Self>) -> AnyElement {
        let _ = cx;
        let group_num = group.number;
        let target = group.target;
        let active = group.active_pane;
        let label = t!("sidebar.pane_heading", n = group_num).into_owned();
        let row_key = gpui::SharedString::from(format!("sidebar-pane-group-{group_num}"));
        let row = div()
            .id(("sidebar-pane-group", group_num))
            .debug_selector(move || format!("sidebar-pane-group-{group_num}"))
            .a11y_button(label.clone())
            .aria_selected(active)
            .flex()
            .flex_none()
            .items_center()
            .gap(theme::s_6())
            .h(theme::h_ctl_xs())
            .px(theme::s_8())
            .when(group_num > 1, |d| d.mt(theme::s_4()))
            .rounded(theme::r_4())
            .cursor_pointer()
            .text_size(theme::fs_12())
            .when(active, |d| {
                d.font_weight(theme::FW_STRONG).text_color(theme::text())
            })
            .when(!active, |d| d.text_color(theme::text_subtle()))
            .hover(|s| s.bg(theme::wash()).text_color(theme::text()))
            .drag_over::<DraggedTab>(|s, _, _, _| s.bg(theme::signal_wash()))
            .on_click(self.on_window(move |this, _: &ClickEvent, window, cx| {
                this.run_sidebar_action(SidebarAction::ActivatePane(target), window, cx);
            }))
            .on_drop(
                self.on_window(move |this, dragged: &DraggedTab, window, cx| {
                    this.tab_drag.clear_dock();
                    let from = this.tab_drag.tab.take().unwrap_or(dragged.ix);
                    this.tab_drag.tabs_origin = None;
                    if let Some(tab_id) = this.tabs.get(from).map(|t| t.id) {
                        this.move_tab_to_dock_leaf(tab_id, target, None, window, cx);
                    }
                }),
            )
            .when(active, |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(theme::s_6())
                        .rounded(theme::R_FULL)
                        .bg(theme::signal()),
                )
            })
            .child(div().flex_1().min_w_0().truncate().child(label));
        self.nav_row(
            row,
            row_key,
            false,
            move || crate::workspace::sidebar_keys::NavRow {
                depth: 1,
                expanded: None,
                open: Rc::new(move |this, window, cx| {
                    this.run_sidebar_action(SidebarAction::ActivatePane(target), window, cx);
                }),
                expand: None,
                menu: None,
                pin: None,
                section: None,
            },
            self.workspace.clone(),
        )
        .into_any_element()
    }

    fn sidebar_tab_pin_button(&self, ix: usize, tab_id: u64) -> Stateful<Div> {
        IconButton::new(
            ("sidebar-tab-pin", tab_id),
            Icon::Pin,
            t!("sidebar.unpin_tab").into_owned(),
        )
        .size(IconButtonSize::Small)
        .icon_color(theme::text_subtle())
        .tooltip(crate::workspace::tooltip(
            t!("sidebar.unpin_tab").to_string(),
        ))
        .on_click(self.on_window(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if let Some(ix) = this.tabs.iter().position(|t| t.id == tab_id) {
                this.toggle_pin(ix, cx);
            }
        }))
        .into_div()
        .flex_none()
        .debug_selector(move || format!("sidebar-tab-pin-{ix}"))
    }

    fn sidebar_tab_close_button(&self, ix: usize, tab_id: u64) -> Stateful<Div> {
        IconButton::new(
            ("sidebar-tab-close", tab_id),
            Icon::Close,
            t!("sidebar.close_tab").into_owned(),
        )
        .size(IconButtonSize::Small)
        .icon_color(theme::text_subtle())
        .tooltip(crate::workspace::tooltip(
            t!("sidebar.close_tab").to_string(),
        ))
        .on_click(self.on_window(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.tab_drag.clicked = None;
            this.close_tab_by_id(tab_id, window, cx);
        }))
        .into_div()
        .flex_none()
        .debug_selector(move || format!("sidebar-tab-close-{ix}"))
    }

    fn sidebar_tab_presses(
        &self,
        leaf_id: DockLeafId,
        tab_id: u64,
        el: Stateful<Div>,
    ) -> Stateful<Div> {
        el.on_click(self.on_window(move |this, e: &ClickEvent, window, cx| {
            let Some(ix) = this.tabs.iter().position(|t| t.id == tab_id) else {
                return;
            };
            let first = this.tab_drag.clicked.take();
            if e.click_count() == 1 {
                this.tab_drag.clicked = Some(tab_id);
            }
            let pinned = this.tabs.get(ix).is_some_and(|t| t.pinned);
            let dbl_closes = crate::settings::SettingsStore::try_global(cx)
                .is_some_and(|s| s.read(cx).settings.double_click_closes_tab);
            if e.click_count() == 2 && first == Some(tab_id) && !pinned && dbl_closes {
                this.close_tab_by_id(tab_id, window, cx);
                return;
            }
            this.activate_dock_tab(leaf_id, tab_id, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Middle,
            self.on_window(move |this, _: &MouseDownEvent, window, cx| {
                this.close_tab_by_id(tab_id, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            self.on_window(move |this, e: &MouseDownEvent, _, cx| {
                if let Some(ix) = this.tabs.iter().position(|t| t.id == tab_id) {
                    let items = this.tab_menu(ix, cx);
                    this.open_sidebar_menu(e.position, items, cx);
                }
            }),
        )
    }

    /// A sidebar tab with the 2 px gap below it also taking clicks/middle-clicks/right-clicks so
    /// nothing between two adjacent sidebar tabs is dead (#2414).
    fn sidebar_with_gap(
        &self,
        leaf_id: DockLeafId,
        tab_id: u64,
        last: bool,
        tab: AnyElement,
    ) -> AnyElement {
        if last {
            return tab;
        }
        let gap = theme::s_2();
        let space = div()
            .id(("sidebar-tab-gap", tab_id))
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(gap)
            .cursor_pointer();
        div()
            .relative()
            .pb(gap)
            .mb(-gap)
            .child(tab)
            .child(self.sidebar_tab_presses(leaf_id, tab_id, space))
            .into_any_element()
    }

    /// One tab row inside the sidebar's pane-grouped Tabs section. Uses distinct element IDs and
    /// debug selectors (`sidebar-tab-{ix}`, `sidebar-tab-close-{ix}`, etc.) so it never collides
    /// with the top tab strip rendered in the same frame.
    #[expect(
        clippy::too_many_lines,
        reason = "one sidebar tab's look, states, tooltip, drag and menu together"
    )]
    fn render_sidebar_tab(
        &self,
        group: &PaneTabGroup,
        pos_in_group: usize,
        ix: usize,
        is_leaf_active: bool,
        indented: bool,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tabs = &self.props.tabs;
        let Some(tab) = tabs.rows.get(ix) else {
            return div().into_any_element();
        };
        let tab_id = tab.id;
        let active_here = is_leaf_active && group.active_pane;
        let beside_here = is_leaf_active && !group.active_pane;
        let row_h = if tab.pinned {
            theme::h_row_tight().min(theme::h_row_side())
        } else {
            theme::h_row_side()
        };
        let close_button = self.sidebar_tab_close_button(ix, tab_id);
        let drag_title = tab.full_title();
        let workspace = self.workspace.clone();
        let row = div()
            .id(gpui::ElementId::from(("sidebar-tab", tab_id)))
            .debug_selector(move || format!("sidebar-tab-{ix}"))
            .h(row_h)
            .when(tab.pinned, |d| d.text_size(theme::fs_13()))
            .flex()
            .flex_none()
            .items_center()
            .gap(theme::s_4())
            .pl(theme::s_8())
            .pr(theme::s_6())
            .rounded(theme::r_8())
            .cursor_pointer()
            .relative()
            .when(active_here, |d| {
                let glide = &self.sidebar_tabs_glide;
                d.when(!glide.moving(), |d| d.child(here_layer()))
                    .child(glide.mark(here_look()))
                    .text_color(theme::text())
            })
            .when(beside_here, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(theme::r_8())
                        .bg(beside_look().fill),
                )
                .text_color(theme::text())
            })
            .when_some(tab.flash, |d, serial| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(theme::r_8())
                        .with_animation(
                            ("sidebar-tab-flash", serial as usize),
                            gpui::Animation::new(crate::motion::FLASH),
                            |el, t| el.bg(theme::blend(theme::signal_wash(), theme::clear(), t)),
                        ),
                )
            })
            .when(!active_here && !beside_here, |d| {
                d.text_color(theme::text_muted())
                    .hover(|s| s.bg(theme::wash()).text_color(theme::text()))
            })
            .map(|d| {
                let place = self.tab_drop_place(ix, "sidebar");
                d.children(place.spring_bar(cx)).drop_target(place)
            })
            .map(|d| self.sidebar_tab_presses(group.target, tab_id, d))
            .a11y(gpui::Role::Tab, drag_title.clone())
            .aria_selected(is_leaf_active)
            .when_some(
                tab.description(),
                gpui::StatefulInteractiveElement::aria_description,
            )
            .when_some(tab.hover_text(), |d, tip| {
                d.tooltip(crate::workspace::tooltip(tip))
            })
            .on_drag(
                DraggedTab {
                    ix,
                    title: drag_title,
                    page: tab.page,
                    root: tab.root(tab.active_pane).cloned(),
                },
                move |dragged, grab, _, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        ws.note_tabs_origin();
                        ws.tab_drag.tab = Some(dragged.ix);
                        if let Some(tab) = ws.tabs.get(dragged.ix) {
                            ws.tab_drag.tabs.lift(tab.id, grab);
                        }
                        cx.notify();
                    });
                    cx.new(|_| dragged.clone())
                },
            );
        let title = tab.titles.first().cloned().unwrap_or_default();
        let icon = if let Some(icon) = tab.page {
            super::page_visual(icon)
        } else {
            let custom = self.tab_icons(tab, cx).into_iter().next().flatten();
            Self::tab_icon(tab, 0, custom)
        };
        // Inline pinned-tab rename renders exclusively in the top tab strip (`render_dock_tab_item`
        // or `render_tab` in title-bar/full-page mode) so only one focused `TextInput` exists per
        // frame regardless of whether the sidebar is open or hidden.
        let title = div()
            .debug_selector(move || format!("sidebar-tab-title-{ix}"))
            .flex_1()
            .min_w_0()
            .truncate()
            .child(title)
            .into_any_element();
        let row = row
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(theme::s_8())
                    .child(div().flex_none().child(icon))
                    .child(title),
            )
            .when(tab.pinned, |d| {
                d.child(self.sidebar_tab_pin_button(ix, tab_id))
            })
            .child(close_button);
        let leaf_id = group.target;
        let row = self.nav_row(
            row,
            sidebar_tab_key(tab_id),
            false,
            move || crate::workspace::sidebar_keys::NavRow {
                depth: 2,
                expanded: None,
                open: Rc::new(move |this, window, cx| {
                    this.activate_dock_tab(leaf_id, tab_id, window, cx);
                    this.focus_active(window, cx);
                }),
                expand: None,
                menu: Some(Rc::new(move |this, cx| {
                    this.tabs
                        .iter()
                        .position(|t| t.id == tab_id)
                        .map_or_else(Vec::new, |ix| this.tab_menu(ix, cx))
                })),
                pin: None,
                section: None,
            },
            self.workspace.clone(),
        );
        let shell = self.sidebar_tab_drag_shell(group.target, pos_in_group, tab_id, row);
        let shell = self.sidebar_with_gap(group.target, tab_id, last, shell);
        if indented {
            div().pl(theme::s_12()).child(shell).into_any_element()
        } else {
            shell
        }
    }
}

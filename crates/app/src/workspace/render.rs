// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Drawing the window: the frame with the sidebar column, the page or the panes, the overlays over
//! them, and the tabs on top.

use gpui::{
    AnyElement, App, ClickEvent, Context, MouseButton, MouseDownEvent, MouseUpEvent, Window, div,
    prelude::*, px,
};
use rust_i18n::t;

use super::sidebar::SidebarAction;
use super::tooltips::{note_drop, note_menu_open};
use super::{
    ClearShelf, CompareFolders, DisconnectSshPeer, DraggedTab, DuplicateTab, FocusPaneDown,
    FocusPaneLeft, FocusPaneRight, FocusPaneUp, GoHome, OpenSetupGuide, OpenTerminal,
    OpenWorkspaces, ReconnectSshPeer, SelectDifferences, ShelfCopyHere, ShelfMoveHere,
    ToggleOperations, TogglePreviewPane, ToggleSyncBrowsing, Workspace, drag_area, strip_drag_area,
    tabmove, tabstrip,
};
use crate::a11y::A11yExt as _;
use crate::theme::{self, UiFont as _};
use crate::workspace::TooltipBelowExt as _;

/// The space above the Ctrl+T palette, which it takes back in a window too short for both.
fn above_palette() -> gpui::Div {
    div()
        .h(crate::theme::scaled_px(96.))
        .min_h(theme::s_8())
        .flex_shrink(1.)
}

impl Render for Workspace {
    #[expect(
        clippy::too_many_lines,
        reason = "the window's element tree reads top to bottom"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::redraw::drawing(cx.entity_id());
        crate::frame_probe::frame_started();
        crate::a11y::sync(window);
        // Only the first frame times the start.
        let start_clock = std::mem::take(&mut self.start_clock);
        self.last_viewport_width = window.viewport_size().width;
        self.sync_window_title(window, cx);
        self.publish_api_state(window, cx);
        self.drop_stale_menu();
        let place_menu = self.render_place_menu(cx);
        // Tooltips stay hidden under a menu and while the layout editor is open (its layer
        // takes the pointer, so a tooltip shown as it opened would never go).
        let pane_menu_open = self
            .drawn()
            .spots()
            .any(|spot| self.view_at(spot).read(cx).has_popup_menu_open());
        let menu_open = self.menu.is_some() || place_menu.is_some() || pane_menu_open;
        note_menu_open(window, menu_open || self.edit.is_some());
        let sidebar_menu = self.render_sidebar_menu(window, cx);
        // After the menu: one that just closed gives the keyboard back to the sidebar this frame,
        // which has to hold it now, or nothing does (#795).
        {
            let sidebar = self.sidebar.read(cx);
            let focused = sidebar.focus.is_focused(window);
            sidebar.keys.focused.set(focused);
        }
        // Any settings dropdown lists shown last frame draw again after this one: with the rows
        // their panes draw now, or not at all once a dropdown (or its pane) closed, and its window
        // goes.
        let popups: Vec<gpui::AnyWindowHandle> =
            self.dropdown_windows.borrow_mut().drain(..).collect();
        if !popups.is_empty() {
            App::defer(cx, move |cx| {
                for popup in popups {
                    let _ = popup.update(cx, |_, window, _| window.refresh());
                }
            });
        }
        self.after_drag(window, cx);
        self.tab_drag.frame();
        self.sidebar.update(cx, |s, cx| {
            s.favorite_drag.frame();
            s.pin_target.update(window, cx);
        });
        self.tab_layout.borrow_mut().clear();
        self.dock_bounds.borrow_mut().begin_frame();
        self.settle_tabs(cx);
        self.sync_locks(cx);
        self.sync_panes(cx);
        self.settings_follow_navigation(cx);
        self.recycle_follow_navigation(cx);
        self.home_follow_navigation(cx);
        self.home_sync_favorite_images(window, cx);
        self.sync_history_pages(cx);
        self.whats_new_follow_navigation(cx);
        self.welcome_follow_navigation(cx);
        // Once the pages followed the navigation: what the tab shows now is settled.
        self.keys_follow_content(window, cx);
        self.run_kept_searches(cx);
        let questions = self.render_covered_questions(window, cx);
        Self::whats_new_on_startup(window, cx);
        Self::welcome_on_startup(window, cx);
        self.sync_shown_workspace(window, cx);
        self.save_session_if_changed(window, cx);
        self.refresh_compare(cx);
        // Every sidebar section hidden (including the sidebar Tabs section) and no foot items:
        // the sidebar has nothing to show, and its column goes (the layout editor brings it back
        // while open, the hidden ones faded).
        let gone = self.edit.is_none() && {
            let runs = super::sidebar::SectionRuns::of(cx);
            // Its bottom row stays for the Shelf and the Recycle Bin. With neither, Settings and
            // the workspaces go to the title row (`window_lead`).
            !runs.sticky_home
                && !runs.above_drawn
                && !runs.tabs_drawn
                && !runs.below_drawn
                && super::sidebar::Sidebar::foot_items(cx).is_empty()
        };
        if theme::set_sidebar_gone(gone) {
            for spot in self.drawn().spots() {
                self.view_at(spot).update(cx, |_, cx| cx.notify());
            }
        }
        // What the sidebar draws from the window, as of this frame: it redraws only if that
        // changed.
        let props = self.sidebar_props(cx);
        self.sidebar.update(cx, |s, cx| s.set_props(props, cx));
        self.begin_layout_frame(cx);
        let body = self.render_body(start_clock, window, cx);
        // The layout editor, while it is open, over the window as it is drawn (`edit_layout.rs`);
        // nothing of it is built otherwise.
        let editor = self.render_layout_editor(window, cx);
        let root = div().id("workspace").key_context("Workspace");
        // Where no place under the pointer takes a drop, the drag card and the cursor of a drag
        // from another program say so.
        crate::explorer::report_nothing(root, crate::explorer::drop_policy::Target::Nothing)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            // Under a translucent material the frame is drawn with a grain instead, which keeps
            // the material's gradient from showing as bands (`grain.rs`, #1164).
            .when(!theme::mica(), |d| d.bg(theme::frame()))
            .text_color(theme::text())
            .ui_font()
            .text_size(theme::fs_14())
            // First, so it hears every mouse event before the elements do.
            .child(self.held_buttons.watch())
            .child(self.touch_hold.watch())
            // Under everything else.
            .children(super::grain::frame_layer())
            .when(
                self.dividers.panes
                    || self.dividers.sidebar
                    || self.dragging_dock_axis() == Some(super::DockAxis::Horizontal),
                gpui::Styled::cursor_col_resize,
            )
            .when(
                self.sidebar.read(cx).places_divider.is_some()
                    || self.dragging_dock_axis() == Some(super::DockAxis::Vertical),
                gpui::Styled::cursor_row_resize,
            )
            .on_action(cx.listener(Self::new_tab))
            .on_action(cx.listener(|this, _: &DuplicateTab, window, cx| {
                this.duplicate_tab(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| {
                let view = this.active_view().clone();
                view.update(cx, |e, _| e.open_terminal(&[]));
            }))
            .on_action(cx.listener(Self::new_window))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(|_, _: &TogglePreviewPane, _, cx| {
                crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                    store.update(|st| st.preview_pane = !st.preview_pane, cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ToggleOperations, _, cx| {
                let view = this.active_view().clone();
                view.update(cx, crate::explorer::Explorer::toggle_ops);
                cx.notify();
            }))
            .on_action(cx.listener(Self::edit_layout))
            .on_action(cx.listener(Self::read_status_line))
            .on_action(cx.listener(Self::show_shelf))
            .on_action(cx.listener(|this, _: &ShelfCopyHere, _, cx| {
                this.shelf_command(&SidebarAction::ShelfToHere { is_move: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &ShelfMoveHere, _, cx| {
                this.shelf_command(&SidebarAction::ShelfToHere { is_move: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &ClearShelf, _, cx| {
                this.shelf_command(&SidebarAction::ShelfClear, cx);
            }))
            .on_action(cx.listener(Self::sidebar_toggle_row))
            .on_action(cx.listener(Self::sidebar_extend_up))
            .on_action(cx.listener(Self::sidebar_extend_down))
            .on_action(cx.listener(Self::sidebar_select_all))
            .on_action(cx.listener(Self::sidebar_take_off))
            .on_action(cx.listener(Self::focus_next_region))
            .on_action(cx.listener(Self::focus_prev_region))
            .on_action(cx.listener(Self::focus_sidebar_tab))
            .on_action(cx.listener(Self::focus_sidebar_favorites))
            .on_action(cx.listener(Self::focus_next_stop))
            .on_action(cx.listener(Self::focus_prev_stop))
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::open_command_palette))
            .on_action(cx.listener(Self::open_new_item_palette))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::close_active))
            .on_action(cx.listener(Self::reopen_closed_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::new_pane_beside))
            .on_action(cx.listener(Self::new_pane_below))
            .on_action(cx.listener(Self::close_active_pane))
            .on_action(cx.listener(Self::move_active_tab_to_pane_beside))
            .on_action(cx.listener(Self::move_active_tab_to_pane_below))
            .on_action(cx.listener(|this, _: &FocusPaneLeft, window, cx| {
                this.focus_pane_direction(super::dock::FocusDirection::Left, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneRight, window, cx| {
                this.focus_pane_direction(super::dock::FocusDirection::Right, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneUp, window, cx| {
                this.focus_pane_direction(super::dock::FocusDirection::Up, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneDown, window, cx| {
                this.focus_pane_direction(super::dock::FocusDirection::Down, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSyncBrowsing, _, cx| {
                this.toggle_sync(cx);
            }))
            .on_action(cx.listener(|this, _: &CompareFolders, _, cx| {
                this.toggle_compare(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectDifferences, _, cx| {
                this.select_differences(cx);
            }))
            .on_action(cx.listener(|this, _: &ReconnectSshPeer, _, cx| {
                this.reconnect_active_ssh_peer(cx);
            }))
            .on_action(cx.listener(|this, _: &DisconnectSshPeer, _, cx| {
                this.disconnect_active_ssh_peer(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWorkspaces, window, cx| {
                this.open_workspaces(window, cx);
            }))
            .on_action(cx.listener(Self::toggle_takeover))
            .on_action(|_: &super::Quit, _, cx| crate::tray::quit(cx))
            .on_action(cx.listener(|this, _: &OpenSetupGuide, window, cx| {
                this.open_welcome(false, None, window, cx);
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, a: &crate::explorer::FocusComputerSearch, window, cx| {
                // Ctrl+K from Home/Recycle opens computer-wide search on the underlying pane, and
                // from Sidebar on a folder tab targets the active folder; never destroy Settings /
                // What's New / Welcome.
                if this.home_open() || this.recycle_open() {
                    this.page_key(window, cx, |e, window, cx| {
                        e.focus_computer_search(a, window, cx);
                    });
                } else if !this.page_shown() {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.focus_computer_search(a, window, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &crate::explorer::FocusSearch, window, cx| {
                if !this.page_shown() {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.focus_search(a, window, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &crate::explorer::FocusFilter, window, cx| {
                if !this.page_shown() {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.focus_filter(a, window, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &crate::explorer::FocusPaneFilter, window, cx| {
                // A page with a search box of its own (Recycle Bin) keeps Ctrl+F (#559);
                // Settings handles Ctrl+F directly; Home / What's New / Welcome never close on Ctrl+F.
                if !this.focus_page_search(window, cx) && !this.page_shown() {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.focus_pane_filter(a, window, cx));
                }
            }))
            .on_action(cx.listener(
                |this, a: &crate::explorer::FocusPaneSubfolders, window, cx| {
                    if !this.page_shown() {
                        let view = this.active_view().clone();
                        view.update(cx, |e, cx| e.focus_pane_subfolders(a, window, cx));
                    }
                },
            ))
            .on_action(cx.listener(|this, a: &crate::explorer::FocusPathBar, window, cx| {
                // Home has the path bar too (#479): the key edits it there, and Home stays.
                if let Some(home) = this.home_focus(cx) {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.edit_path_on_home(home, window, cx));
                    return;
                }
                if !this.page_shown() {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.focus_path_bar(a, window, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &crate::explorer::GoUp, window, cx| {
                // Nothing is above Home (#878), and Ctrl+Alt+Up never dismisses docked Settings /
                // What's New / Welcome pages.
                if this.home_open()
                    || this.settings_open()
                    || this.whats_new_open()
                    || this.welcome_open()
                {
                    return;
                }
                // Recycle Bin steps aside; from a drive's root Up would open Home over it.
                this.page_key(window, cx, |e, window, cx| {
                    if !e.at_drive_root() {
                        e.go_up(a, window, cx);
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &GoHome, window, cx| {
                this.open_home(false, window, cx);
            }))
            // Back on Welcome/Settings/What's New closes the page (matching the sidebar Back
            // button); on folders, Home, and Recycle Bin it steps through pane history.
            .on_action(cx.listener(|this, a: &crate::explorer::GoBack, window, cx| {
                if !this.close_non_history_page(window, cx) {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| e.go_back(a, window, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &crate::explorer::GoForward, window, cx| {
                let view = this.active_view().clone();
                view.update(cx, |e, cx| e.go_forward(a, window, cx));
            }))
            // From a page or the sidebar; a pane with the keyboard undoes by itself.
            .on_action(cx.listener(|this, a: &crate::explorer::UndoFileOp, window, cx| {
                let view = this.active_view().clone();
                view.update(cx, |e, cx| e.undo_file_op(a, window, cx));
            }))
            .on_action(cx.listener(|this, a: &crate::explorer::RedoFileOp, window, cx| {
                let view = this.active_view().clone();
                view.update(cx, |e, cx| e.redo_file_op(a, window, cx));
            }))
            .capture_action(cx.listener(|this, _: &crate::explorer::GoBack, window, cx| {
                if this.close_non_history_page(window, cx) {
                    cx.stop_propagation();
                } else if Self::across_tabs(cx) {
                    cx.stop_propagation();
                    this.step_timeline(true, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::explorer::GoForward, window, cx| {
                if Self::across_tabs(cx) {
                    cx.stop_propagation();
                    this.step_timeline(false, window, cx);
                }
            }))
            // Mouse back/forward act on release, like File Explorer and browsers (#497).
            .capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, window, cx| {
                if event.button == MouseButton::Left && cx.has_active_drag() {
                    note_drop(window);
                }
                let MouseButton::Navigate(direction) = event.button else {
                    return;
                };
                if crate::press_guard::is_cancel(event) {
                    return;
                }
                let back = direction == gpui::NavigationDirection::Back;
                // Let Welcome and What's New Highlights handle mouse Back themselves to turn steps;
                // Settings and What's New list close on Back even in AcrossTabs mode.
                if back && (this.settings_open() || (this.whats_new_open() && !this.highlights_open())) {
                    cx.stop_propagation();
                    this.close_non_history_page(window, cx);
                    return;
                }
                if Self::across_tabs(cx) {
                    cx.stop_propagation();
                    this.step_timeline(back, window, cx);
                }
            }))
            // A two-finger touchpad swipe anywhere in the window goes back or forward (#70).
            .on_scroll(cx.listener(Self::on_swipe))
            // Mouse back/forward anywhere in the window (the sidebar, the tab list, Home and the
            // other pages) move the active tab; over a list the pane itself handles them (#8).
            .on_mouse_up(
                MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    if !this.close_non_history_page(window, cx) {
                        let view = this.active_view().clone();
                        view.update(cx, |e, cx| e.go_back(&crate::explorer::GoBack, window, cx));
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Navigate(gpui::NavigationDirection::Forward),
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    let view = this.active_view().clone();
                    view.update(cx, |e, cx| {
                        e.go_forward(&crate::explorer::GoForward, window, cx);
                    });
                }),
            )
            // Pressing or releasing Ctrl/Shift/Alt during a drag updates the drop action shown on
            // the drag card at once (#1474).
            .on_modifiers_changed(|_, window, cx| {
                crate::explorer::keys_changed_mid_drag(window, cx);
            })
            .child(body)
            .children(self.render_dock_overlay(cx))
            .children(self.render_drag_out_watch(cx))
            .children(Self::render_drag_end_watch(cx))
            .children(self.render_tab_drop_watch(cx))
            .children(editor)
            .children(sidebar_menu)
            .children(place_menu)
            .children(questions)
            // One note at a time in the corner.
            .map(|d| match Self::render_unsaved_note(cx) {
                Some(note) => d.child(note),
                None => d
                    .children(self.render_welcome_tip(cx))
                    .children(self.render_update_notice(cx))
                    .children(self.render_updated_notice(cx)),
            })
            .children(self.render_recycle_ask())
            .children(self.dialogs.net())
            .children(self.dialogs.archive_password())
            .children(self.saved.card())
            .children(self.palette.open.as_ref().map(|(palette, _)| {
                // Ctrl+T: clicking the backdrop closes it.
                let veil = div()
                    .id("palette-veil")
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    // A light scrim over the whole window (sidebar and title bar too), like
                    // Quick Look; it occludes so the list underneath shows no hover.
                    .occlude()
                    .bg(theme::scrim())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            this.dismiss_palette(window, cx);
                        }),
                    )
                    .child(above_palette())
                    // Ctrl+T panel slides down and fades in (with the veil).
                    .child(crate::motion::appear(
                        div().child(palette.clone()),
                        "palette-appear",
                        0.,
                        -crate::motion::SLIDE,
                    ));
                crate::motion::appear(veil, "palette-veil-appear", 0., 0.)
            }))
            // Dismissed: the veil and panel fade out together, inert.
            .children(
                self.palette.closing
                    .as_ref()
                    .filter(|_| self.palette.open.is_none())
                    .map(|ghost| {
                        gpui::AnimationExt::with_animation(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .bg(theme::scrim())
                                .child(above_palette())
                                .child(crate::motion::inert(div().child(ghost.value.clone()))),
                            ghost.id("palette-leave"),
                            crate::motion::exit(),
                            |el, t| crate::motion::slide_out(el, t, 0., 0.),
                        )
                    }),
            )
            .children(crate::frame_probe::marker())
            // Over everything else: the edges that resize the window where the system doesn't.
            .children(crate::chrome::resize_frame(window))
            // What "Read status line" says (`status_read.rs`).
            .children(self.status_said.element())
            // Last, so it is what a screen reader finds at the window's bottom edge.
            .children(self.render_status_line(cx))
    }
}

/// How far the window's status bar reaches past the window's left, right and bottom edges, into
/// the invisible resize border Windows counts as part of the window.
const STATUS_REACH: f32 = 24.;

impl Workspace {
    /// The window under its overlays: the sidebar's column and what the active tab shows (a
    /// page, or the panes), with the tabs over it when they are in the title bar.
    fn render_body(
        &self,
        start_clock: crate::explorer::StartClock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Left column: full sidebar, clipped cleanly when narrowed arbitrarily (down to 0 px).
        let left = div()
            .id("sidebar-column")
            .debug_selector(|| "sidebar-column".to_owned())
            .w(theme::sidebar_width())
            .flex_none()
            .h_full()
            .overflow_hidden()
            .relative()
            .flex()
            .flex_col()
            .child(self.sidebar.clone());
        // All folders and pages (Home, Settings, Recycle Bin, What's New, Welcome) render through
        // the unified always-dock `render_panes` pipeline so the window never drops out of
        // multi-pane mode.
        if !self.page_shown() {
            self.hand_start_clock(start_clock, cx);
        }
        let content = self.render_panes(window, cx);
        // Tabs in the title bar: the window's title row (tabs, window buttons) sits above a
        // 1-leaf dock; when 2+ panes are docked, each pane owns its own per-pane dock strip so
        // there are never duplicate top strips.
        let content = if Self::tabs_in_title(cx) && self.dock.is_single_leaf() {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.render_title_tabs(window, cx))
                .child(div().flex().flex_1().min_h_0().child(content))
                .into_any_element()
        } else {
            content
        };
        // While the layout editor is open, its dock under the content, which it pushes up
        // (`edit_layout.rs`).
        let content = match self.render_layout_dock(window, cx) {
            Some(dock) => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(div().flex().flex_1().min_h_0().min_w_0().child(content))
                .child(dock)
                .into_any_element(),
            None => content,
        };
        // With nothing to show the sidebar's column isn't drawn (`theme::sidebar_gone`): the
        // window leaves the gap before the paper it leaves after it, its top a drag area as the
        // title row's.
        let gone = theme::sidebar_gone();
        let left = if gone {
            div()
                .w(theme::sidebar_width())
                .flex_none()
                .h_full()
                .child(drag_area("sidebar-gap", cx).w_full().h(theme::h_bar()))
                .into_any_element()
        } else {
            left.into_any_element()
        };
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .child(left)
            .child(content)
            .when(!gone, |d| d.child(self.render_sidebar_edge(cx)))
            .into_any_element()
    }

    /// The window's status bar for screen readers (#795): the active pane's status row, as one
    /// status bar along the window's bottom edge. NVDA's "read status bar" (NVDA+End) takes the
    /// element at the window's bottom-left corner and looks for a status bar among it and its
    /// parents; the panes' own rows start right of the sidebar, so it never found one. It reaches
    /// past the edges (the corner NVDA uses may be the window's outer one) and is 2 px tall
    /// inside, takes no pointer and draws nothing. Only while a screen reader is attached, and
    /// none while a page (Home, Settings, the Recycle Bin) is shown.
    fn render_status_line(&self, cx: &App) -> Option<AnyElement> {
        if !crate::a11y::active() || self.page_focus(cx).is_some() {
            return None;
        }
        let text = self.active_view().read(cx).status_line(cx)?;
        Some(
            div()
                .id("window-status")
                .debug_selector(|| "window-status".to_owned())
                .a11y(gpui::Role::Status, text)
                .absolute()
                .left(px(-STATUS_REACH))
                .right(px(-STATUS_REACH))
                .bottom(px(-STATUS_REACH))
                .h(px(STATUS_REACH + 2.))
                .into_any_element(),
        )
    }
}

impl Workspace {
    /// While tabs closed with the mouse keep their widths (#488): watches the window's pointer
    /// and lets them go once it is off the strip. The tabs over the strip take its hover, so the
    /// strip's own hover can't tell.
    fn strip_leave_watch(&self, side: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.strips[side].hold.get()?;
        let ws = cx.entity().downgrade();
        Some(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
                        if phase == gpui::DispatchPhase::Capture && !bounds.contains(&e.position) {
                            let _ = ws.update(cx, Self::strip_left);
                        }
                    });
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        )
    }

    /// The tabs on top: in a row of their own under the title row, with "+", the drag area, the
    /// Workspaces button and the tab layout button; or (`in_title`) just the tabs, for the title
    /// row that has the rest (`title_bar.rs`), where they shrink further before the "All tabs"
    /// list takes over from the scroll buttons. `part` is which strip: with two sides each has
    /// one, the left one without what the window has once (the Workspaces and layout buttons).
    #[expect(
        clippy::too_many_lines,
        reason = "the strip's parts left to right, as on screen"
    )]
    pub(super) fn render_tab_strip(
        &self,
        part: &tabstrip::StripPart,
        in_title: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let side = part.side;
        let strip = &self.strips[side];
        // The tab the strip shows.
        let shown = part
            .tabs
            .clone()
            .find(|&ix| self.shown_on_strip(ix))
            .unwrap_or(part.tabs.start);
        // Its highlight travels to the new one when it changes (#605).
        let shown_id = self.tabs.get(shown).map(|t| t.id);
        self.sidebar.read(cx).tabs_glide[side].target(shown_id.as_ref());
        let tabs: Vec<AnyElement> = part
            .tabs
            .clone()
            .map(|ix| {
                // Pinned tabs are as wide as their title needs and don't shrink, like a
                // browser's (#1513).
                let pinned = self.tabs[ix].pinned;
                let pinned_w = if pinned && !in_title {
                    Some(self.pinned_tab_width(side, ix, window, cx))
                } else {
                    None
                };
                div()
                    // Both sides' tabs on one strip: a line where the right side's start.
                    .when(part.line_at == Some(ix), |d| {
                        d.relative().pl(theme::s_8()).child(
                            div()
                                .debug_selector(|| "strip-sides-line".to_owned())
                                .absolute()
                                .left(theme::s_2())
                                .top(theme::s_6())
                                .bottom(theme::s_6())
                                .w(theme::scaled_px(1.))
                                .bg(theme::line_strong()),
                        )
                    })
                    .when_some(pinned_w, |d, w| d.w(w).flex_none())
                    // Down to a width that keeps the titles apart (#533); past that the strip
                    // scrolls.
                    .when(!pinned && !in_title, |d| {
                        d.w(self.unpinned_tab_width(side))
                            .min_w(crate::theme::scaled_px(tabstrip::TAB_MIN_W))
                            .flex_shrink(1.)
                    })
                    // In the title bar every tab gives way, down to its icon and buttons, before
                    // the "All tabs" list shows (U-2-4).
                    .when(in_title, |d| {
                        d.w(if pinned {
                            crate::theme::scaled_px(tabstrip::PINNED_TAB_W)
                        } else {
                            self.unpinned_tab_width(side)
                        })
                        .min_w(crate::theme::scaled_px(if pinned {
                            tabstrip::PINNED_TITLE_TAB_MIN_W
                        } else {
                            tabstrip::TITLE_TAB_MIN_W
                        }))
                        .flex_shrink(1.)
                    })
                    .child(self.sidebar.update(cx, |s, cx| s.render_tab(ix, cx)))
                    .into_any_element()
            })
            .collect();
        // The tab shown is scrolled into view each time it changes (opened, switched to with keys).
        let scroll = &strip.scroll;
        let place = shown - part.tabs.start;
        // Again when the strip changes width (the window was made narrower, say).
        let reveal = (place, scroll.bounds().size.width);
        if strip.revealed.get() != Some(reveal) {
            // Once the tabs were laid out (the first frame after opening has no places yet).
            if scroll.bounds_for_item(place).is_some() {
                strip.revealed.set(Some(reveal));
                scroll.scroll_to_item(place);
            } else if reveal.1 <= px(0.) {
                // Not laid out yet: once more next frame (never in a loop).
                cx.notify();
            }
        }
        // Tabs cut off: scroll buttons at both ends of the tabs say so and step to them (#541).
        // In the title bar the "All tabs" list after them does instead (`title_bar.rs`).
        let edges = tabstrip::StripEdges::of(scroll);
        let strip_w = in_title.then(|| self.title_strip_width(part)).flatten();
        let right = part.is_right();
        let two = part.two;
        let strip = div()
            .id("tab-strip")
            .debug_selector(|| part.selector("tab-strip"))
            .relative()
            .child(self.tab_area_recorder(if right {
                tabmove::AreaPart::RightStrip
            } else {
                tabmove::AreaPart::Strip
            }))
            .a11y(gpui::Role::TabList, self.strip_label(part, cx))
            // Dropping a tab between tabs or on the empty space to the right moves it to the end.
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                let right = two.then_some(right);
                this.drop_tab_on_strip(right, true, dragged, window, cx);
            }))
            // A tab dragged over from the other side's strip goes on this one at once.
            .when(two, |d| {
                d.on_drag_move(cx.listener(
                    move |this, e: &gpui::DragMoveEvent<DraggedTab>, window, cx| {
                        this.on_tab_over_strip(right, e, window, cx);
                    },
                ))
            })
            // Tabs closed with the mouse keep their widths until the pointer leaves (#488).
            .children(self.strip_leave_watch(side, cx))
            .flex()
            .items_center()
            .gap(theme::s_4());
        let strip = if in_title {
            // Its tabs' own widths, or what the title row leaves them when that is less, giving
            // way down to nothing; the row's empty drag area is what is left over. The width is
            // the basis, so a row that turns out narrower than counted still shrinks it.
            strip.h_full().min_w_0().when_some(strip_w, gpui::Styled::w)
        } else {
            strip
                .h(theme::h_bar())
                .pl(theme::s_8())
                .pr(theme::s_8())
                .flex_none()
        };
        let compact_lead = !in_title
            && !part.is_right()
            && Self::compact_chrome(cx)
            && theme::sidebar_gone()
            && !self.page_shown();
        strip
            .when(compact_lead, |d| d.child(self.window_lead(cx)))
            .when(edges.overflow && !in_title, |d| {
                d.child(Self::strip_scroll_button(part, false, edges.back, cx))
            })
            // Under the tabs: where the active tab's highlight travels.
            .child(self.sidebar.read(cx).tabs_glide[side].layer(scroll.clone()))
            // A drag resting at either end scrolls the tabs that way.
            .children(crate::explorer::edge_scroller(
                scroll.clone(),
                crate::explorer::ScrollAxis::Horizontal,
                cx,
            ))
            // Too many tabs to fit: they scroll sideways (the wheel scrolls them too) instead of
            // the last ones being cut off.
            .child(
                div()
                    .id("tab-strip-tabs")
                    .debug_selector(|| part.selector("tab-strip-tabs"))
                    .flex()
                    .items_center()
                    .gap(theme::s_4())
                    .min_w_0()
                    // In the title bar, with the strip's width set: what the strip has left.
                    .when(strip_w.is_some(), gpui::Styled::flex_1)
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    .children(tabs),
            )
            .when(edges.overflow && !in_title, |d| {
                d.child(Self::strip_scroll_button(part, true, edges.forward, cx))
                    // Every tab, to pick one without scrolling to it: as in the title bar.
                    .child(Self::all_tabs_list(part, tabstrip::TitleFold::KEPT, cx))
            })
            // After the tabs, so it reads their layout of this frame.
            .when(in_title, |d| d.child(self.strip_watch(side, edges)))
            // Maximized, the screen's top edge is the pointer's stop: the tabs reach it, where the
            // title row's drag area would take the click and start moving the window (#1095).
            .when(in_title && window.is_maximized(), |d| {
                d.child(
                    div()
                        .id("tab-strip-edge")
                        .debug_selector(|| "tab-strip-edge".to_owned())
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(tabstrip::top_edge_reach())
                        .cursor_pointer()
                        // Under the pointer the drag area behind it isn't asked: not a caption.
                        .occlude()
                        .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                            this.click_tab_column(e.position().x, window, cx);
                        })),
                )
            })
            .when(!in_title, |d| {
                d.children(self.strip_row_end(part, edges, window, cx))
            })
            .into_any_element()
    }

    /// What the strip's own row has after the tabs: "+", the drag area, and fallback
    /// operations/admin controls when the sidebar is hidden in compact chrome; the trailing
    /// controls appear once, at the end of the row.
    fn strip_row_end(
        &self,
        part: &tabstrip::StripPart,
        edges: tabstrip::StripEdges,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let side = part.two.then_some(part.is_right());
        let (name, command) = super::palette_overlay::new_tab_button_hint(cx);
        let tip = crate::commands::with_key(&name, command, cx);
        let mut end = vec![
            div()
                .id("strip-new-tab")
                .debug_selector(|| part.selector("strip-new-tab"))
                .a11y_button(name)
                .when_some(crate::commands::key_now(command, cx), |d, key| {
                    d.aria_keyshortcuts(key)
                })
                .tooltip_below(tip)
                .size(theme::h_ctl())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(theme::r_8())
                .cursor_pointer()
                .hover(|s| s.bg(theme::wash_strong()))
                .child(
                    gpui::svg()
                        .path(crate::assets::Icon::Plus.path())
                        .size(theme::icon())
                        .text_color(theme::text_muted()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.new_tab_on(side, window, cx);
                }))
                .into_any_element(),
            strip_drag_area(cx)
                .debug_selector(|| part.selector("strip-drag"))
                .flex_1()
                .min_w(theme::s_32())
                .h_full()
                .into_any_element(),
        ];
        if part.ends_row()
            && Self::compact_chrome(cx)
            && theme::sidebar_gone()
            && !self.page_shown()
        {
            let ops = self
                .active_view()
                .clone()
                .update(cx, |e, cx| e.render_title_ops(true, true, window, cx));
            end.extend(ops);
        }
        // After the tabs, so it reads their layout of this frame.
        end.push(self.strip_watch(part.side, edges));
        end
    }

    /// Closes Welcome, Settings, or What's New when active (matching the sidebar Back button).
    pub(super) fn close_non_history_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.welcome_open() {
            self.close_welcome(window, cx);
            true
        } else if self.settings_open() {
            self.close_settings(&super::settings_panel::CloseSettings, window, cx);
            true
        } else if self.whats_new_open() {
            self.close_whats_new(window, cx);
            true
        } else {
            false
        }
    }

    /// "+" of a strip: a new tab on its side (`None`: the only strip), as Ctrl+T there.
    pub(super) fn new_tab_on(
        &mut self,
        side: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(right) = side {
            self.activate_side(right, window, cx);
        }
        self.open_new_tab_from_button(window, cx);
    }

    /// What a strip is called for a screen reader: which side's it is, with two.
    fn strip_label(&self, part: &tabstrip::StripPart, cx: &mut Context<Self>) -> String {
        let label = self.tabs_label(cx);
        if !part.two {
            return label;
        }
        let side = if part.is_right() {
            t!("split.right_side")
        } else {
            t!("split.left_side")
        };
        crate::a11y::item_label(&label, &[side.into_owned()])
    }
}

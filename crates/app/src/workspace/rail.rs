// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Sidebar top brand row, sidebar width toggle (`Ctrl+B`), and legacy peek state helpers.
//!
//! Collapsed icon-rail mode is retired: the sidebar resizes smoothly to any width down to `0 px`,
//! and `Ctrl+B` toggles between `0 px` and the previous/default width.

use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, DispatchPhase, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, Window, canvas, div, prelude::*, px, svg,
};
use rust_i18n::t;

use super::sidebar::Sidebar;
use super::{ToggleSidebar, TooltipBelowExt as _, Workspace};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::explorer::Explorer;
use crate::layout::marks::{self, Mark};
use crate::settings::SettingsStore;
use crate::theme;

/// Legacy hover-peek state kept for rename/keyboard hold hooks.
#[derive(Default)]
pub(super) struct Peek {
    /// Whether the legacy peek overlay is open.
    open: bool,
    /// Bumped by every hover change, so a pending close drops.
    hover: u64,
    /// A close is pending.
    closing: bool,
    /// What holds the peek open, if anything.
    held: Held,
    /// Serial for leaving animation.
    ghost: Option<u64>,
    ghost_task: Option<gpui::Task<()>>,
}

/// What holds the sidebar open for rename/keyboard actions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Held {
    #[default]
    No,
    /// A favorite's rename box, until the rename ends (#795).
    ForRename,
    /// The keyboard, until it leaves the sidebar ("Show shelf", #2203).
    ForKeys,
}

impl Peek {
    /// Whether the peek overlay is open.
    pub(super) const fn is_open(&self) -> bool {
        self.open
    }

    /// Open for the keyboard, until it leaves the sidebar.
    pub(super) const fn held_for_keys(&self) -> bool {
        matches!(self.held, Held::ForKeys)
    }

    /// Something holds it open whatever the pointer does.
    const fn is_held(&self) -> bool {
        !matches!(self.held, Held::No)
    }

    /// A hover change: a pending open or close from before it drops.
    const fn bump(&mut self) -> u64 {
        self.hover += 1;
        self.hover
    }

    /// No hover change came after the one that gave `ticket`.
    const fn is_current(&self, ticket: u64) -> bool {
        self.hover == ticket
    }
}

/// Delay constant reused by settings hover previews.
pub(super) const PEEK_OPEN: Duration = Duration::from_millis(250);
/// Delay constant reused by settings hover previews.
pub(super) const PEEK_CLOSE: Duration = Duration::from_millis(200);

fn icon(icon: Icon, selected: bool) -> AnyElement {
    svg()
        .path(icon.path())
        .size(theme::icon())
        .flex_none()
        .text_color(if selected {
            theme::text()
        } else {
            theme::text_muted()
        })
        .into_any_element()
}

impl Workspace {
    /// Ctrl+B or the sidebar button: toggles the sidebar width smoothly between `0 px` and its
    /// previous/default width (no collapsed icon rail).
    pub(super) fn toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hiding = theme::sidebar_full_width() > px(0.);
        if hiding {
            let current = theme::sidebar_base();
            self.dividers.sidebar_from = if current > 0. { current } else { -1. };
            let had_keys = self.sidebar.read(cx).focus.contains_focused(window, cx);
            theme::set_sidebar_base(0.);
            SettingsStore::global(cx).update(cx, |s, cx| {
                s.update(|st| st.sidebar_width = 0., cx);
            });
            if had_keys {
                self.focus_active(window, cx);
            }
        } else {
            let restore = if self.dividers.sidebar_from > 0. {
                self.dividers.sidebar_from
            } else {
                -1.
            };
            theme::set_sidebar_base(restore);
            SettingsStore::global(cx).update(cx, |s, cx| {
                s.update(|st| st.sidebar_width = restore, cx);
            });
        }
        cx.notify();
    }

    /// Collapsed icon rail mode is retired; always `false`.
    pub(crate) const fn sidebar_is_rail() -> bool {
        false
    }

    /// Opens the full sidebar over the collapsed one for a favorite's rename box (#795).
    pub(super) fn rename_peek(&mut self, cx: &mut Context<Self>) {
        self.hold_peek(Held::ForRename, cx);
    }

    /// Holds peek open until [`Self::end_rename_peek`].
    pub(super) fn hold_peek(&self, held: Held, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |s, _| {
            s.peek.bump();
            s.peek.open = true;
            s.peek.held = held;
        });
        cx.notify();
    }

    /// The rename ended: release any peek hold.
    pub(super) fn end_rename_peek(&mut self, cx: &mut Context<Self>) {
        let held = self
            .sidebar
            .update(cx, |s, _| std::mem::take(&mut s.peek.held));
        if held != Held::No && self.sidebar.read(cx).peek.open {
            self.sidebar.update(cx, |s, _| {
                s.peek.bump();
                s.peek.open = false;
            });
            self.fade_out_peek(cx);
            cx.notify();
        }
    }

    /// How far the full sidebar travels when expanding.
    pub(super) fn drawer_travel() -> f32 {
        f32::from(theme::sidebar_full_width() - theme::rail_w())
    }

    /// The button that hides or shows the sidebar of window `ws`.
    pub(super) fn sidebar_toggle(
        ws: gpui::WeakEntity<Self>,
        cx: &App,
    ) -> gpui::Stateful<gpui::Div> {
        let label = if theme::sidebar_full_width() <= px(0.) {
            t!("sidebar.expand")
        } else {
            t!("sidebar.collapse")
        }
        .into_owned();
        div()
            .id("sidebar-toggle")
            .debug_selector(|| "sidebar-toggle".to_owned())
            .a11y_button(label.clone())
            .when_some(crate::commands::key_now("toggle_sidebar", cx), |d, key| {
                d.aria_keyshortcuts(key)
            })
            .size(theme::h_ctl())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(theme::r_8())
            .cursor_pointer()
            .hover(|s| s.bg(theme::wash_strong()))
            .child(icon(Icon::Sidebar, false))
            // Below the button like Back and Forward beside it, not at the mouse (#246).
            .tooltip_below(crate::commands::with_key(&label, "toggle_sidebar", cx))
            // Where the layout editor finds it (`layout/marks.rs`).
            .map(|d| marks::mark(d, Mark::Item(crate::layout::Item::SidebarToggle)))
            // Hide it (#948), Ctrl+B staying; the navigation group's "Show hidden items" and the
            // layout editor bring it back.
            .on_mouse_down(MouseButton::Right, {
                let ws = ws.clone();
                move |e: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                    let _ = ws.update(cx, |this, cx| {
                        let mut items =
                            super::arrange::item_rows(crate::layout::Item::SidebarToggle, &[]);
                        items.extend(super::arrange::area_rows(crate::layout::Area::Nav, cx));
                        items.push(super::arrange::edit_row());
                        this.open_sidebar_menu(e.position, items, cx);
                    });
                }
            })
            .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = ws.update(cx, |this, cx| {
                    this.toggle_sidebar(&ToggleSidebar, window, cx);
                });
            })
    }

    /// Whether the sidebar's button was hidden (#948): it isn't drawn then, but while the layout
    /// editor is open, faded, so it can be shown again.
    pub(super) fn sidebar_toggle_hidden(cx: &App) -> bool {
        SettingsStore::try_global(cx).is_some_and(|s| {
            crate::layout::is_hidden(crate::layout::Item::SidebarToggle, &s.read(cx).settings)
        })
    }

    /// Hover-peek is retired along with collapsed rail mode.
    pub(super) const fn peek_pointer_moved(&mut self, _: &MouseMoveEvent, _: &mut Context<Self>) {}

    /// The pointer left the window (#841).
    pub(super) fn peek_pointer_left(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        if !sidebar.peek.open || sidebar.peek.is_held() || sidebar.favorite_drag.pin_dragging {
            return;
        }
        self.close_peek_soon(cx);
    }

    /// Close the open peek after [`PEEK_CLOSE`], unless a hover change comes first.
    fn close_peek_soon(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.read(cx).peek.closing {
            return;
        }
        self.sidebar.update(cx, |s, _| s.peek.closing = true);
        let ticket = self.sidebar.update(cx, |s, _| s.peek.bump());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PEEK_CLOSE).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar.update(cx, |s, _| s.peek.closing = false);
                if this.sidebar.read(cx).peek.is_current(ticket) {
                    this.sidebar.update(cx, |s, _| s.peek.open = false);
                    this.fade_out_peek(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Window-wide listener for the pointer leaving the window, for [`Self::peek_pointer_left`].
    pub(super) fn watch_pointer_exit(cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let _ = this.update(cx, Self::peek_pointer_left);
                    }
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// Cleans up the leaving ghost after `motion::EXIT`.
    fn fade_out_peek(&mut self, cx: &mut Context<Self>) {
        if !crate::motion::enabled() {
            return;
        }
        let serial = self.sidebar.read(cx).peek.ghost.unwrap_or(0) + 1;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::motion::EXIT + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sidebar.read(cx).peek.ghost == Some(serial) {
                    this.sidebar.update(cx, |s, _| s.peek.ghost = None);
                    cx.notify();
                }
            });
        });
        self.sidebar.update(cx, |s, _| {
            s.peek.ghost = Some(serial);
            s.peek.ghost_task = Some(task);
        });
    }
}

/// The title row of the sidebar and its operation-center button: drawn by the sidebar, what they
/// do to the window going through [`Sidebar::on_window`].
impl Sidebar {
    /// The navigation group's buttons put in the sidebar's top row (#707), in their order, each
    /// with whether it is hidden: the hidden ones only while the layout editor is open (`editing`),
    /// drawn faded. Whatever is in the panes' bars leaves the row the mark, the drag area and the
    /// sidebar's button.
    fn brand_row_items(editing: bool, cx: &App) -> Vec<(crate::layout::Item, bool)> {
        let here: Vec<(crate::layout::Item, bool)> = SettingsStore::try_global(cx).map_or_else(
            || {
                crate::layout::Region::Nav
                    .items()
                    .iter()
                    .map(|i| (*i, false))
                    .collect()
            },
            |s| {
                let s = &s.read(cx).settings;
                crate::layout::nav_order(crate::settings::NavPlace::SidebarTop, s)
                    .into_iter()
                    .map(|i| (i, crate::layout::is_hidden(i, s)))
                    .filter(|(_, hidden)| editing || !hidden)
                    .collect()
            },
        );
        if editing {
            here
        } else {
            Self::fitting(here, cx)
        }
    }

    /// Clickable Arke winged-folder icon at the top-left of the sidebar: opens the window menu
    /// (Restore/Maximize, Move, Resize, Minimize, Close) on left-click or right-click.
    fn render_brand_mark(&self, peek: bool) -> AnyElement {
        let open = self.props.arke_menu_open;
        let tip = t!("window.menu_tip").into_owned();
        let (id, selector) = if peek {
            ("peek-arke-menu-button", "peek-arke-menu-button")
        } else {
            ("arke-menu-button", "arke-menu-button")
        };
        let brand_at = self.brand_at.clone();
        let brand_at_right = self.brand_at.clone();
        let brand_at_a11y = self.brand_at.clone();
        div()
            .id(id)
            .debug_selector(move || selector.to_owned())
            .a11y_button(tip.clone())
            .a11y_open_close(open, self.workspace.clone(), move |this, window, cx| {
                let from = (!peek)
                    .then(|| brand_at_a11y.get())
                    .flatten()
                    .map(super::sidebar::MenuAt::Below);
                this.open_arke_window_menu(
                    from,
                    gpui::point(theme::s_12(), theme::h_bar()),
                    window,
                    cx,
                );
            })
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::r_8())
            .cursor_pointer()
            .when(open, |d| d.bg(theme::wash_strong()))
            .when(!open, |d| d.hover(|s| s.bg(theme::wash())))
            .when(!peek, |d| d.child(self.brand_at.noted()))
            .child(crate::brand::sidebar_mark())
            .when(!open, |d| d.tooltip_below(tip))
            .on_mouse_down(
                MouseButton::Left,
                self.on_window(|this, _: &MouseDownEvent, _, cx| {
                    this.sidebar_menu_button_down(
                        super::sidebar::SidebarMenuTrigger::ArkeWindow,
                        cx,
                    );
                }),
            )
            .on_click(self.on_window(move |this, e: &ClickEvent, window, cx| {
                if this.consume_suppressed_menu_click(super::sidebar::SidebarMenuTrigger::ArkeWindow)
                {
                    return;
                }
                let from = (!peek)
                    .then(|| brand_at.get())
                    .flatten()
                    .map(super::sidebar::MenuAt::Below);
                this.open_arke_window_menu(from, e.position(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                self.on_window(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if this.menu_closed_trigger.take_if(|(t, _)| {
                        *t == super::sidebar::SidebarMenuTrigger::ArkeWindow
                    }).is_some() {
                        return;
                    }
                    let from = (!peek)
                        .then(|| brand_at_right.get())
                        .flatten()
                        .map(super::sidebar::MenuAt::Below);
                    this.open_arke_window_menu(from, e.position, window, cx);
                }),
            )
            .into_any_element()
    }

    /// Leading top-left window drag area (#1116) paired with the clickable Arke icon (as siblings,
    /// so the drag region never intercepts clicks on `arke-menu-button`).
    fn render_brand_lead(&self, peek: bool) -> gpui::Div {
        let lead_id = if peek {
            "peek-brand-lead"
        } else {
            "brand-lead"
        };
        div()
            .h_full()
            .flex()
            .flex_none()
            .items_center()
            .child(
                super::drag_area_of(lead_id, self.workspace.clone())
                    .debug_selector(move || lead_id.to_owned())
                    .w(theme::s_12())
                    .h_full()
                    .flex_none(),
            )
            .child(self.render_brand_mark(peek))
    }

    /// Operation history row immediately below the Arke top row in the sidebar.
    pub(super) fn render_sidebar_op_center(
        &self,
        peek: bool,
        draw_flyout: bool,
        window: &Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let view = self.props.view.clone()?;
        Some(view.update(cx, |e, cx| {
            e.render_sidebar_op_center(
                crate::explorer::OpButtonStyle::SidebarRow { peek },
                draw_flyout,
                window,
                cx,
            )
        }))
    }

    /// The sidebar top row has the Arke mark (which opens the window menu), then back, forward and
    /// refresh for the active pane, optional admin shield in compact chrome, and trailing window
    /// drag area.
    pub(super) fn render_brand_row(&self, peek: bool, cx: &App) -> Option<gpui::Div> {
        use crate::explorer::{GoForward, Refresh, ghost_button, ghost_button_signal};
        let view = self.props.view.clone()?;
        let (can_back, can_forward, can_refresh) = view.read(cx).nav_state();
        // With animations off, a refresh that just landed tints the button instead (#612).
        let refreshed = view.read(cx).refresh_tinted();
        let nav = move |run: fn(&mut Explorer, &mut Window, &mut Context<Explorer>)| {
            let view = view.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |e, cx| run(e, window, cx));
            }
        };
        let props = &self.props;
        let (back_tip, forward_tip) = props.nav_tips.clone();
        let editing = marks::on();
        let here = Self::brand_row_items(editing, cx);
        // Full-screen pages (Recycle Bin, Settings, What's New, Welcome) have no pane bar of
        // their own: show Back in the sidebar top row while one is open so mouse users can still
        // step back even when Back defaults to the pane bar.
        let page_back = !editing
            && (props.settings_open
                || props.recycle_open
                || props.whats_new_open
                || props.welcome_open)
            && !here.iter().any(|(i, _)| *i == crate::layout::Item::Back);
        // Where the layout editor finds the group's buttons and the row (`layout/marks.rs`).
        let mark = |item| marks::mark(div(), Mark::Item(item));
        let mut buttons: Vec<AnyElement> = Vec::new();
        if page_back {
            buttons.push(self.brand_back(can_back, back_tip.clone(), cx));
        }
        for (item, hidden) in here {
            use crate::layout::Item;
            let el = match item {
                Item::Back => self.brand_back(can_back, back_tip.clone(), cx),
                Item::Forward => mark(Item::Forward)
                    .on_mouse_down(MouseButton::Right, self.history_menu(false))
                    .child(ghost_button(
                        "forward",
                        Icon::ArrowRight,
                        can_forward,
                        forward_tip.clone(),
                        nav(|e, w, cx| e.go_forward(&GoForward, w, cx)),
                    ))
                    .into_any_element(),
                Item::Refresh => mark(Item::Refresh)
                    .on_mouse_down(MouseButton::Right, self.nav_item_menu(Item::Refresh))
                    .child(ghost_button_signal(
                        "refresh",
                        Icon::Refresh,
                        refreshed,
                        can_refresh,
                        crate::commands::with_key(t!("nav.refresh"), "refresh", cx),
                        nav(|e, w, cx| e.refresh(&Refresh, w, cx)),
                    ))
                    .into_any_element(),
                _ => mark(Item::EditLayout)
                    .on_mouse_down(MouseButton::Right, self.nav_item_menu(Item::EditLayout))
                    .child(crate::explorer::edit_layout_button())
                    .into_any_element(),
            };
            buttons.push(if hidden {
                div().opacity(0.35).child(el).into_any_element()
            } else {
                el
            });
        }
        // The sidebar's button, unless it was hidden (#948); faded while the layout editor is
        // open, as the hidden buttons beside it are. Stacked beside the nav buttons on the left,
        // leaving the remaining width on the right as window drag area.
        let toggle_hidden = Workspace::sidebar_toggle_hidden(cx);
        let toggle = (editing || !toggle_hidden).then(|| {
            let toggle = Workspace::sidebar_toggle(self.workspace.clone(), cx);
            div().when(toggle_hidden, |d| d.opacity(0.35)).child(toggle)
        });
        let admin = (Workspace::compact_chrome(cx)
            && cx.has_global::<crate::explorer::AdminAlone>())
        .then(|| {
            crate::explorer::admin_mark_id(if peek {
                "peek-admin-mark"
            } else {
                "admin-mark"
            })
        });
        // Keep the brand row even when every top-left button is hidden so the Arke mark, top-left
        // window drag area (#1116), and sidebar alignment with the pane top edge stay intact.
        Some(
            marks::mark(div(), Mark::SidebarTop)
                .w(theme::sidebar_full_width())
                .h(theme::h_bar())
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_2())
                .child(self.render_brand_lead(peek))
                .children(buttons)
                .children(toggle)
                .children(admin)
                .child(
                    super::drag_area_of("brand", self.workspace.clone())
                        .h_full()
                        .flex_1()
                        .min_w_0(),
                ),
        )
    }

    /// The buttons of the sidebar's top row a narrow sidebar has room for, beside the mark, the
    /// sidebar's own button, and any admin shield, which they pushed out over the tabs (#985). The
    /// layout editor's goes first (it is in the menus too), then Refresh (F5), then Forward.
    fn fitting(
        mut here: Vec<(crate::layout::Item, bool)>,
        cx: &App,
    ) -> Vec<(crate::layout::Item, bool)> {
        use crate::layout::Item;
        let mark = theme::s_2() + crate::brand::sidebar_mark_size() + theme::s_8() + theme::s_2();
        let toggle = theme::s_2() + theme::h_ctl() + theme::s_8();
        let admin =
            if Workspace::compact_chrome(cx) && cx.has_global::<crate::explorer::AdminAlone>() {
                theme::h_ctl() + theme::s_2()
            } else {
                px(0.)
            };
        let room = theme::sidebar_full_width() - theme::s_12() - mark - toggle - admin;
        let button = theme::h_ctl() + theme::s_2();
        for item in [Item::EditLayout, Item::Refresh, Item::Forward] {
            if button * here.len() as f32 <= room {
                break;
            }
            here.retain(|(i, _)| *i != item);
        }
        here
    }

    /// Back in the sidebar's top row: with Settings or a page with nothing before it open, it
    /// closes the page; otherwise it goes back in the active pane's history, its right click
    /// listing it.
    fn brand_back(&self, can_back: bool, tip: impl std::fmt::Display, cx: &App) -> AnyElement {
        use crate::explorer::{GoBack, ghost_button};
        let props = &self.props;
        let Some(view) = props.view.clone() else {
            return div().into_any_element();
        };
        if props.settings_open
            || props.whats_new_open
            || props.welcome_open
            || ((props.recycle_open || props.home_open) && !can_back)
        {
            // With Settings open, or a page with nothing before it, back closes
            // the page and shows the folder under it. Home and the Recycle Bin
            // with a history before them step through it like any other
            // location.
            let close = ghost_button(
                "back",
                Icon::ArrowLeft,
                true,
                crate::commands::with_key(t!("nav.back"), "go_back", cx),
                self.on_window(|this, _: &ClickEvent, window, cx| {
                    // The welcome page alone: the tab it was opened from
                    // (What's new, Settings) comes back and stays.
                    if this.welcome_open() {
                        this.close_welcome(window, cx);
                        return;
                    }
                    this.close_settings(&super::settings_panel::CloseSettings, window, cx);
                    this.close_recycle(window, cx);
                    this.close_home(window, cx);
                    this.close_whats_new(window, cx);
                }),
            );
            // The layout editor arranges it here too: over Home it found no Back (#1690).
            marks::mark(div(), Mark::Item(crate::layout::Item::Back))
                .child(close)
                .into_any_element()
        } else {
            // Hovering here during a drag goes back after a countdown, an escape hatch for a
            // wrong spring-open.
            marks::mark(div(), Mark::Item(crate::layout::Item::Back))
                .on_mouse_down(MouseButton::Right, self.history_menu(true))
                .child(crate::spring::back_target(
                    "sidebar",
                    crate::spring::Target::Workspace(self.workspace.clone()),
                    can_back,
                    ghost_button(
                        "back",
                        Icon::ArrowLeft,
                        can_back,
                        tip,
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            view.update(cx, |e, cx| e.go_back(&GoBack, window, cx));
                        },
                    ),
                    cx,
                ))
                .into_any_element()
        }
    }

    /// Right click on Refresh or the pen in the sidebar's top row: where else the navigation group
    /// can go, and hiding the button (R-6).
    fn nav_item_menu(
        &self,
        item: crate::layout::Item,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        self.on_window(move |this, e: &MouseDownEvent, _, cx| {
            let items = super::arrange::nav_item_menu(item, cx);
            this.open_sidebar_menu(e.position, items, cx);
        })
    }

    /// Right click on a back or forward button outside the panes: lists the active pane's
    /// folders.
    fn history_menu(
        &self,
        back: bool,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        self.on_window(move |this, e: &MouseDownEvent, _, cx| {
            let view = this.active_view().clone();
            this.open_history_menu(&view, back, e.position, cx);
        })
    }
}

/// The new-version dot on the Settings button.
pub(super) fn update_dot(cx: &App) -> Option<AnyElement> {
    crate::update::UpdateState::has_news(cx).then(|| {
        div()
            .absolute()
            .top(crate::theme::scaled_px(6.))
            .right(crate::theme::scaled_px(6.))
            .size(crate::theme::scaled_px(7.))
            .rounded(theme::R_FULL)
            .bg(theme::signal())
            .into_any_element()
    })
}

// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Tabs on top when there are many (#533, #541): titles stay readable, the strip scrolls with
//! buttons at its ends, and every tab keeps a visible, clickable close button
//! (`workspace/tabstrip.rs`).

use std::sync::Arc;

use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point, px, size};

use super::*;
use crate::theme;

/// Every tab shows this folder name, the title measured in #533.
const NAME: &str = "Quarterly Reports 2026";

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn folder_named(name: &str, ix: usize) -> String {
    format!(r"C:\q{ix}\{name}")
}

fn folder(ix: usize) -> String {
    folder_named(NAME, ix)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} drawn"))
}

/// `debug_bounds` takes static names.
fn tab_part(part: &str, ix: usize) -> &'static str {
    Box::leak(format!("{part}-{ix}").into_boxed_str())
}

/// Opens tabs on folders `from..to` after the ones already open, each waited on to list.
fn open_more(ws: &Entity<Workspace>, cx: &mut VisualTestContext, from: usize, to: usize) {
    open_more_named(ws, cx, NAME, from, to);
}

/// [`open_more`] on folders named `name`.
fn open_more_named(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    name: &str,
    from: usize,
    to: usize,
) {
    for ix in from..to {
        let path = folder_named(name, ix);
        ws.update_in(cx, |ws, window, cx| {
            let at = ws.tab_views().count();
            ws.open_tab(PathBuf::from(&path), at, true, window, cx);
        });
        let view = ws.update(cx, |ws, _| ws.active_view().clone());
        wait_until(cx, &view, "load", loaded(&path));
    }
}

/// Tabs on top with `tabs` tabs open (of `folders` folders named [`NAME`]) in a window `width`
/// wide; the first tab is active.
fn strip_with_tabs(
    cx: &mut TestAppContext,
    folders: usize,
    tabs: usize,
    width: f32,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    strip_with_names(cx, NAME, folders, tabs, width)
}

/// [`strip_with_tabs`] on folders named `name`.
fn strip_with_names<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    folders: usize,
    tabs: usize,
    width: f32,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let fs = FakeFs::new();
    for ix in 0..folders {
        fs.insert_many(folder_named(name, ix), 1);
    }
    let (ws, cx) = setup_workspace_with(
        cx,
        fs,
        Arc::new(FakeShell::default()),
        &folder_named(name, 0),
    );
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(&folder_named(name, 0)));
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Horizontal,
                cx,
            );
        });
    });
    open_more_named(&ws, cx, name, 1, tabs);
    ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
    cx.simulate_resize(size(px(width), px(700.)));
    settle(cx);
    (ws, cx)
}

/// How wide `text` is in the UI font at the tabs' size.
fn text_width(cx: &mut VisualTestContext, text: &str) -> Pixels {
    text_width_at(cx, text, theme::fs_14())
}

/// How wide `text` is in the UI font at `size`.
fn text_width_at(cx: &mut VisualTestContext, text: &str, size: Pixels) -> Pixels {
    cx.update(|window, _| {
        let run = gpui::TextRun {
            len: text.len(),
            font: theme::ui_font_at(gpui::FontWeight::NORMAL),
            color: gpui::Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(
                gpui::SharedString::from(text.to_owned()),
                size,
                &[run],
                None,
            )
            .width
    })
}

/// The first `chars` characters of the title and the ellipsis after them.
fn title_start(cx: &mut VisualTestContext, chars: usize) -> Pixels {
    let start: String = NAME.chars().take(chars).collect();
    text_width(cx, &format!("{start}\u{2026}"))
}

fn offset(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Pixels {
    ws.update(cx, |ws, _| ws.strip_offset_for_test())
}

fn press(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx);
}

/// #533: twelve tabs in a 1200 px window used to shrink to "Qu…". They now stop at the minimum
/// width and the strip scrolls, so each title keeps a dozen characters on an inactive tab and
/// most of that with the close button showing.
#[gpui::test]
#[ignore = "retired by spotcobuild always-on DockTree scrollable dock strip"]
fn many_tabs_keep_readable_titles(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 12, 12, 1200.);
    assert!(
        ws.update(cx, |ws, _| ws.strip_max_offset_for_test()) > px(0.),
        "twelve tabs overflow the strip"
    );
    let room = title_start(cx, 10);
    for ix in 0..12 {
        let tab = bounds(cx, tab_part("tab", ix));
        assert!(
            tab.size.width >= theme::scaled_px(160.) - px(0.5),
            "tab {ix} stops at the minimum width: {tab:?}"
        );
        let title = bounds(cx, tab_part("tab-title", ix)).size.width;
        assert!(
            title >= room,
            "tab {ix}'s title has {title:?}, wanted at least {room:?}"
        );
    }
}

/// Every horizontal strip tab (active and inactive alike) keeps a visible, clickable close button
/// inside its bounds without shifting title widths on hover.
#[gpui::test]
#[ignore = "retired by spotcobuild always-on DockTree scrollable dock strip"]
fn horizontal_tabs_always_keep_visible_close_buttons(cx: &mut TestAppContext) {
    let (_ws, cx) = strip_with_tabs(cx, 3, 3, 1200.);
    let active = bounds(cx, "tab-title-0").size.width;
    let inactive = bounds(cx, "tab-title-1").size.width;
    let tab_active = bounds(cx, "tab-0");
    let tab_inactive = bounds(cx, "tab-1");
    assert!(
        (tab_active.size.width - tab_inactive.size.width).abs() < px(0.5),
        "the tabs are as wide: {tab_active:?} and {tab_inactive:?}"
    );
    assert!(
        (active - inactive).abs() < px(0.5),
        "active ({active:?}) and inactive ({inactive:?}) tabs share consistent title room"
    );
    for ix in 0..3 {
        let tab_b = bounds(cx, tab_part("tab", ix));
        let close_b = bounds(cx, tab_part("tab-close", ix));
        assert!(
            close_b.size.width > px(0.)
                && close_b.left() >= tab_b.left()
                && close_b.right() <= tab_b.right() + px(1.),
            "tab {ix}'s close button ({close_b:?}) sits cleanly inside tab bounds ({tab_b:?})"
        );
    }
}

/// Whether the strip can scroll back and forward, as its buttons show it.
fn edges(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (bool, bool) {
    ws.update(cx, |ws, _| ws.strip_edges_for_test())
}

/// #541: the scroll buttons show only while the tabs overflow, sit at both ends of the tabs, are
/// dimmed at the ends, and step the strip about a tab at a time.
#[gpui::test]
#[ignore = "retired by spotcobuild always-on DockTree scrollable dock strip"]
fn scroll_buttons_show_when_the_tabs_overflow(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 14, 3, 1200.);
    assert!(
        cx.debug_bounds("strip-scroll-left").is_none()
            && cx.debug_bounds("strip-scroll-right").is_none(),
        "three tabs fit: no buttons"
    );

    open_more(&ws, cx, 3, 14);
    ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
    settle(cx);
    let tabs = bounds(cx, "tab-strip-tabs");
    let left = bounds(cx, "strip-scroll-left");
    let right = bounds(cx, "strip-scroll-right");
    assert!(
        left.right() <= tabs.left() + px(0.5) && right.left() >= tabs.right() - px(0.5),
        "the buttons at both ends of the tabs: {left:?} {tabs:?} {right:?}"
    );
    assert_eq!(offset(&ws, cx), px(0.), "the first tab, active, is in view");
    assert_eq!(edges(&ws, cx), (false, true), "only forward at the start");
    // "All tabs" right after them, before "+", as in the title bar (#318).
    let all = bounds(cx, "all-tabs");
    let new_tab = bounds(cx, "strip-new-tab");
    assert!(
        all.left() >= right.right() - px(0.5) && all.right() <= new_tab.left() + px(0.5),
        "between the forward button and +: {right:?} {all:?} {new_tab:?}"
    );

    // Back at the start does nothing.
    press(cx, left.center());
    assert_eq!(offset(&ws, cx), px(0.));

    // Forward: about one tab.
    let step = bounds(cx, "tab-1").size.width + theme::s_4();
    press(cx, right.center());
    let moved = -offset(&ws, cx);
    assert!(
        moved > px(0.) && moved <= step + px(1.),
        "one press moves about a tab: {moved:?} of {step:?}"
    );
    assert_eq!(edges(&ws, cx), (true, true));

    // On to the end, where forward stops.
    let max = ws.update(cx, |ws, _| ws.strip_max_offset_for_test());
    for _ in 0..20 {
        if offset(&ws, cx) <= -max + px(0.5) {
            break;
        }
        let at = bounds(cx, "strip-scroll-right").center();
        press(cx, at);
    }
    assert!(offset(&ws, cx) <= -max + px(0.5), "the end is reached");
    assert_eq!(edges(&ws, cx), (true, false), "only back at the end");
    let end = offset(&ws, cx);
    let at = bounds(cx, "strip-scroll-right").center();
    press(cx, at);
    assert_eq!(offset(&ws, cx), end, "forward at the end does nothing");
    let last = tab_part("tab", 13);
    let last_tab = bounds(cx, last);
    assert!(
        last_tab.right() <= tabs.right() + px(1.),
        "the last tab shows: {last_tab:?} in {tabs:?}"
    );

    // Back steps toward the start again.
    let at = bounds(cx, "strip-scroll-left").center();
    press(cx, at);
    assert!(offset(&ws, cx) > end, "back moves toward the start");

    // Switching tabs still brings the active one into view.
    for ix in [5, 0] {
        ws.update_in(cx, |ws, window, cx| ws.activate(ix, window, cx));
        settle(cx);
    }
    let first = bounds(cx, "tab-0");
    assert!(
        first.left() >= tabs.left() - px(1.),
        "the active tab is scrolled into view: {first:?} in {tabs:?}"
    );

    // Fewer tabs again: the buttons go.
    for _ in 0..11 {
        ws.update_in(cx, |ws, window, cx| {
            let last = ws.tab_views().count() - 1;
            ws.close_tab(last, window, cx);
        });
    }
    settle(cx);
    assert!(
        cx.debug_bounds("strip-scroll-left").is_none()
            && cx.debug_bounds("strip-scroll-right").is_none(),
        "three tabs fit again: no buttons"
    );
    assert!(cx.debug_bounds("all-tabs").is_none(), "nor the list");
}

/// #2376: once enough tabs are closed, the scroll buttons and "All tabs" go by themselves, with
/// nothing else to draw the window again, and then the window comes to rest.
#[gpui::test]
#[ignore = "retired by spotcobuild always-on DockTree scrollable dock strip"]
fn the_buttons_go_by_themselves_once_the_tabs_fit(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 14, 14, 1100.);
    settle(cx);
    assert!(cx.debug_bounds("all-tabs").is_some(), "too many to fit");

    ws.update_in(cx, |ws, window, cx| {
        while ws.tab_views().count() > 3 {
            let last = ws.tab_views().count() - 1;
            ws.close_tab(last, window, cx);
        }
    });
    cx.run_until_parked();
    // Only the frames Arke asks for itself.
    let mut frames = 0;
    while cx.update(gpui::Window::simulate_next_frame) > 0 {
        cx.run_until_parked();
        frames += 1;
        assert!(frames < 30, "the window comes to rest");
    }
    assert!(cx.debug_bounds("all-tabs").is_none(), "the list goes");
    assert!(
        cx.debug_bounds("strip-scroll-left").is_none()
            && cx.debug_bounds("strip-scroll-right").is_none(),
        "and the scroll buttons"
    );
}

/// A tab on the strip shows its folder's full path on hover, as a tab in the sidebar does; the
/// tabs keep their width and the strip its scroll buttons.
#[gpui::test]
#[ignore = "retired by spotcobuild always-on DockTree scrollable dock strip"]
fn a_tab_on_the_strip_shows_its_path_on_hover(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 14, 14, 1200.);
    let tab = bounds(cx, "tab-1");
    assert!(
        tab.size.width >= theme::scaled_px(160.) - px(0.5),
        "{tab:?}"
    );
    assert!(cx.debug_bounds("strip-scroll-right").is_some());
    assert_eq!(
        ws.update(cx, |ws, cx| ws.tab_tip(1, cx)),
        Some(folder(1)),
        "the full path"
    );
    // Over the title, clear of the close button at the tab's end.
    let at = Point {
        x: tab.left() + px(24.),
        y: tab.center().y,
    };
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    settle(cx);
    assert!(
        cx.debug_bounds("tooltip-card").is_some(),
        "the path, on hover"
    );
    let away = Point {
        x: px(1100.),
        y: px(650.),
    };
    cx.simulate_mouse_move(away, None, Modifiers::none());
    settle(cx);
    assert!(
        cx.debug_bounds("tooltip-card").is_none(),
        "gone with the pointer"
    );
}

/// #1513: a pinned tab on top is as wide as its title needs, up to a normal tab's width, so
/// there is room for the whole name while the strip has room, and no more. It was a fixed
/// 132 px, which cut a name of ten characters whatever the window's width.
#[gpui::test]
#[ignore = "retired by spotcobuild always-on DockTree scrollable dock strip"]
fn a_pinned_tab_on_top_shows_its_whole_title_while_there_is_room(cx: &mut TestAppContext) {
    const TITLE: &str = "Reports 2026";
    let (ws, cx) = strip_with_names(cx, TITLE, 2, 2, 1400.);
    ws.update(cx, |ws, cx| ws.toggle_pin(0, cx));
    settle(cx);
    // Pinned tabs are drawn smaller than the others.
    let wanted = text_width_at(cx, TITLE, theme::fs_13());
    let title = bounds(cx, tab_part("tab-title", 0)).size.width;
    assert!(
        title >= wanted - px(0.5),
        "the pinned tab's title has {title:?}, the whole name takes {wanted:?}"
    );
    assert!(
        title <= wanted + px(4.),
        "and no more than it needs: {title:?} for {wanted:?}"
    );
}

/// Splitting and unsplitting a tab, at any window width, never moves the tabs off the top: only
/// a click on a tab layout control writes the layout (#2105).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn splitting_a_tab_never_moves_the_tabs_to_the_sidebar(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 2, 2, 1400.);
    let layout = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let s = &crate::settings::SettingsStore::global(cx).read(cx).settings;
            (s.tab_layout, s.tab_strip_place)
        })
    };
    let before = layout(cx);
    assert_eq!(before.0, crate::settings::TabLayout::Horizontal);
    for width in [1400., 700., 420.] {
        cx.simulate_resize(size(px(width), px(700.)));
        settle(cx);
        for _ in 0..3 {
            let view = ws.update(cx, |ws, _| ws.active_view().clone());
            view.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
            settle(cx);
            assert_eq!(layout(cx), before, "split at {width} px wide");
            let view = ws.update(cx, |ws, _| ws.active_view().clone());
            view.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
            settle(cx);
            assert_eq!(layout(cx), before, "unsplit at {width} px wide");
        }
    }
}

/// Regression: in `TabStripPlace::TitleBar` at narrow window widths, both pinned and unpinned
/// tabs respect their minimum widths (`PINNED_TITLE_TAB_MIN_W` / `TITLE_TAB_MIN_W`) so pin and
/// close buttons never overlap or overflow past the tab's right edge.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn title_bar_narrow_tabs_keep_pin_and_close_inside_bounds(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 8, 8, 720.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                    st.tab_strip_place = crate::settings::TabStripPlace::TitleBar;
                },
                cx,
            );
        });
    });
    ws.update(cx, |ws, cx| ws.toggle_pin(0, cx));
    settle(cx);

    assert!(
        cx.debug_bounds("all-tabs").is_some(),
        "narrow title bar with 8 tabs shows the All tabs overflow button"
    );

    let pinned_tab = bounds(cx, "tab-0");
    let pinned_pin = bounds(cx, "tab-pin-0");
    let pinned_close = bounds(cx, "tab-close-0");
    assert!(
        pinned_tab.size.width >= theme::scaled_px(88.) - px(0.5),
        "pinned title-bar tab width ({:?}) respects PINNED_TITLE_TAB_MIN_W",
        pinned_tab.size.width
    );
    assert!(
        pinned_pin.right() <= pinned_close.left() + px(0.5),
        "pin ({pinned_pin:?}) must not overlap close ({pinned_close:?})"
    );
    assert!(
        pinned_close.left() >= pinned_tab.left()
            && pinned_close.right() <= pinned_tab.right() + px(1.),
        "pinned close ({pinned_close:?}) must fit inside tab ({pinned_tab:?})"
    );

    for ix in 1..8 {
        let tab_b = bounds(cx, tab_part("tab", ix));
        let close_b = bounds(cx, tab_part("tab-close", ix));
        assert!(
            tab_b.size.width >= theme::scaled_px(64.) - px(0.5),
            "unpinned title-bar tab {ix} width ({:?}) respects TITLE_TAB_MIN_W",
            tab_b.size.width
        );
        assert!(
            close_b.left() >= tab_b.left() && close_b.right() <= tab_b.right() + px(1.),
            "unpinned close {ix} ({close_b:?}) must fit inside tab ({tab_b:?})"
        );
    }
}

/// Regression: sidebar tabs (active, inactive, pinned, and unpinned alike) keep visible,
/// clickable close buttons simultaneously alongside the top horizontal tab strip.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn vertical_sidebar_tabs_always_keep_visible_clickable_close_buttons(cx: &mut TestAppContext) {
    let (ws, cx) = strip_with_tabs(cx, 4, 4, 1200.);
    ws.update(cx, |ws, cx| ws.toggle_pin(0, cx));
    ws.update_in(cx, |ws, window, cx| ws.activate(1, window, cx));
    settle(cx);

    // Both top dock strip and sidebar Tabs section are drawn simultaneously with no tab-layout toggle.
    assert!(
        cx.debug_bounds("dock-tab-strip-1").is_some(),
        "top dock strip visible"
    );
    assert!(
        cx.debug_bounds("tabs-header").is_some(),
        "sidebar Tabs heading visible"
    );
    assert!(
        cx.debug_bounds("sidebar-pane-group-1").is_some(),
        "Pane 1 header visible"
    );
    assert!(
        cx.debug_bounds("toggle-tab-layout").is_none(),
        "obsolete tab layout toggle button must not exist"
    );

    for ix in 0..4 {
        let tab_b = bounds(cx, tab_part("sidebar-tab", ix));
        let close_b = bounds(cx, tab_part("sidebar-tab-close", ix));
        assert!(
            close_b.size.width > px(0.)
                && close_b.size.height > px(0.)
                && close_b.left() >= tab_b.left()
                && close_b.right() <= tab_b.right() + px(1.),
            "sidebar tab {ix} close ({close_b:?}) must sit inside tab ({tab_b:?})"
        );
    }
    let pin_0 = bounds(cx, "sidebar-tab-pin-0");
    let close_0 = bounds(cx, "sidebar-tab-close-0");
    assert!(
        pin_0.right() <= close_0.left() + px(0.5),
        "pinned sidebar tab pin ({pin_0:?}) must not overlap close ({close_0:?})"
    );

    // Clicking `×` on an inactive unpinned sidebar tab closes it cleanly.
    let close_2 = bounds(cx, "sidebar-tab-close-2").center();
    press(cx, close_2);
    assert_eq!(ws.read_with(cx, |ws, _| ws.tab_views().count()), 3);

    // Clicking `×` on the inactive pinned sidebar tab closes it cleanly too.
    let close_0 = bounds(cx, "sidebar-tab-close-0").center();
    press(cx, close_0);
    assert_eq!(ws.read_with(cx, |ws, _| ws.tab_views().count()), 2);
}

/// Legacy `settings.json` with `"tab_layout": "vertical"` parses silently without unread warnings,
/// and the workspace still shows BOTH top tab strip and sidebar Tabs section with no toggle button.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn legacy_vertical_tab_layout_setting_loads_cleanly_with_unified_tabs(cx: &mut TestAppContext) {
    let raw = br#"{"tab_layout": "vertical", "tab_strip_place": "own_row"}"#;
    let (parsed, unread) = crate::settings::decode_noting(raw).expect("legacy json parses");
    assert!(
        unread.is_empty(),
        "legacy tab_layout must not trigger unread warnings: {unread:?}"
    );
    assert_eq!(parsed.tab_layout, crate::settings::TabLayout::Vertical);

    let (ws, cx) = strip_with_tabs(cx, 2, 2, 1200.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Vertical,
                cx,
            );
        });
    });
    settle(cx);

    let tab_ids = ws.read_with(cx, |ws, _| ws.dock().all_tab_ids());
    let tab0_sel: &'static str = Box::leak(format!("dock-tab-{}", tab_ids[0]).into_boxed_str());
    let tab1_sel: &'static str = Box::leak(format!("dock-tab-{}", tab_ids[1]).into_boxed_str());
    assert!(
        cx.debug_bounds("dock-tab-strip-1").is_some(),
        "top dock strip stays on"
    );
    assert!(
        cx.debug_bounds(tab0_sel).is_some() && cx.debug_bounds(tab1_sel).is_some(),
        "top dock strip tabs rendered"
    );
    assert!(
        cx.debug_bounds("tabs-header").is_some()
            && cx.debug_bounds("sidebar-pane-group-1").is_some()
            && cx.debug_bounds("sidebar-tab-0").is_some()
            && cx.debug_bounds("sidebar-tab-1").is_some(),
        "sidebar Tabs section grouped by pane rendered simultaneously"
    );
    assert!(
        cx.debug_bounds("toggle-tab-layout").is_none(),
        "toggle-tab-layout button is gone"
    );
}

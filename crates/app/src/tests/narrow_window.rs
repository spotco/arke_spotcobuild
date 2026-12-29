// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests: narrow windows keep the full sidebar expanded until manually collapsed.

use super::favorites::change;
use super::*;
use crate::theme;

fn width(cx: &mut VisualTestContext) -> gpui::Pixels {
    cx.debug_bounds("sidebar-column").unwrap().size.width
}

fn resize(cx: &mut VisualTestContext, width: f32) {
    cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(480.)));
    cx.run_until_parked();
}

/// Resizing below 720 px never collapses the sidebar automatically; the sidebar resize edge stays
/// available and usable at narrow widths.
#[gpui::test]
fn a_narrow_window_keeps_the_sidebar_expanded(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\a"));

    resize(cx, 720.);
    assert_eq!(width(cx), theme::sidebar_full_width());
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!(cx.debug_bounds("sidebar-edge").is_some());

    resize(cx, 500.);
    assert_eq!(width(cx), theme::sidebar_full_width(), "stays expanded");
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!(
        cx.debug_bounds("sidebar-edge").is_some(),
        "edge stays usable"
    );
    assert!(!settings(cx).sidebar_collapsed);

    // Dragging the sidebar edge works in a narrow window too.
    let edge = cx.debug_bounds("sidebar-edge").unwrap().center();
    let none = gpui::Modifiers::none();
    cx.simulate_mouse_down(edge, gpui::MouseButton::Left, none);
    cx.simulate_mouse_move(
        gpui::point(gpui::px(180.), edge.y),
        Some(gpui::MouseButton::Left),
        none,
    );
    cx.simulate_mouse_up(
        gpui::point(gpui::px(180.), edge.y),
        gpui::MouseButton::Left,
        none,
    );
    cx.run_until_parked();
    assert_eq!(width(cx), gpui::px(180.));
    assert!(!settings(cx).sidebar_collapsed);

    // Dragging past the collapse threshold still manually collapses, and expanding restores it.
    let edge = cx.debug_bounds("sidebar-edge").unwrap().center();
    cx.simulate_mouse_down(edge, gpui::MouseButton::Left, none);
    cx.simulate_mouse_move(
        gpui::point(gpui::px(60.), edge.y),
        Some(gpui::MouseButton::Left),
        none,
    );
    cx.simulate_mouse_up(
        gpui::point(gpui::px(60.), edge.y),
        gpui::MouseButton::Left,
        none,
    );
    cx.run_until_parked();
    assert_eq!(width(cx), theme::rail_w());
    assert!(settings(cx).sidebar_collapsed);
    assert!(cx.debug_bounds("sidebar-edge").is_some());

    // Widening does not override manual collapse.
    resize(cx, 1000.);
    assert_eq!(width(cx), theme::rail_w());
    assert!(settings(cx).sidebar_collapsed);
}

/// Ctrl+B in a narrow window manually collapses and expands the sidebar (persisting the setting)
/// rather than opening a temporary overlay, and resizing never flips the user's choice.
#[gpui::test]
fn ctrl_b_toggles_sidebar_manually_in_a_narrow_window(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\a"));
    resize(cx, 500.);
    let list = view.read_with(cx, gpui::Focusable::focus_handle);
    let keys_in_sidebar =
        |cx: &mut VisualTestContext| !cx.update(|window, _| list.is_focused(window));

    // Starts expanded; keyboard focus in the sidebar survives narrow resizing.
    assert_eq!(width(cx), theme::sidebar_full_width());
    cx.simulate_keystrokes("f6");
    cx.run_until_parked();
    assert!(keys_in_sidebar(cx));
    resize(cx, 540.);
    assert!(keys_in_sidebar(cx));
    resize(cx, 500.);
    assert!(keys_in_sidebar(cx));

    // Ctrl+B manually collapses to the rail and moves focus back to the folder list.
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(width(cx), theme::rail_w());
    assert!(cx.debug_bounds("sidebar-rail").is_some());
    assert!(cx.debug_bounds("sidebar-peek").is_none());
    assert!(settings(cx).sidebar_collapsed);
    assert!(!keys_in_sidebar(cx));

    // Ctrl+B again expands back to the full sidebar.
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(width(cx), theme::sidebar_full_width());
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!(!settings(cx).sidebar_collapsed);

    // Resizing wide and back to narrow keeps it expanded.
    resize(cx, 1000.);
    assert_eq!(width(cx), theme::sidebar_full_width());
    resize(cx, 500.);
    assert_eq!(width(cx), theme::sidebar_full_width());
}

/// In the smallest window the buttons at the bottom of the collapsed rail and the palette are
/// whole, and the expanded sidebar leaves the file pane intact without clipping the palette.
#[gpui::test]
fn everything_is_inside_the_smallest_window(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\a"));
    change(cx, |st| {
        st.tab_layout = crate::settings::TabLayout::Vertical;
    });
    ws.update_in(cx, |ws, window, cx| {
        for at in 1..4 {
            ws.open_tab(PathBuf::from(r"C:\a"), at, true, window, cx);
        }
    });
    cx.update(|_, cx| {
        crate::saved_workspaces::WorkspaceStore::global(cx).update(cx, |s, cx| {
            s.update(
                |w| {
                    for name in ["One", "Two", "Three"] {
                        let _ = w.save(name, vec![saved_tab(r"C:\a", false)], 0);
                    }
                },
                cx,
            );
        });
    });
    resize(cx, 500.);
    assert_eq!(width(cx), theme::sidebar_full_width());

    // Palette stays inside the smallest window even with the full sidebar open.
    cx.simulate_keystrokes("ctrl-shift-t");
    cx.run_until_parked();
    let palette = cx.debug_bounds("location-palette").unwrap();
    assert!(palette.left() > gpui::px(0.) && palette.right() < gpui::px(500.));
    assert!(palette.bottom() <= gpui::px(480.), "{palette:?}");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Manually collapsed rail in the smallest window still keeps its bottom buttons inside.
    change(cx, |st| st.sidebar_collapsed = true);
    assert_eq!(width(cx), theme::rail_w());
    assert!(cx.debug_bounds("rail One").is_some());
    let settings = format!("rail {}", t!("settings.title"));
    let bottom = cx.debug_bounds(settings.leak()).unwrap().bottom();
    assert!(bottom <= gpui::px(480.), "{bottom:?}");
}

/// In a narrow (<720 px) window the sidebar starts expanded, clicking the toggle button manually
/// collapses it to the rail (preserving hover-peek when enabled), and clicking again re-expands it.
#[gpui::test]
fn toggle_button_and_hover_peek_work_in_a_narrow_window(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\a"));
    change(cx, |st| {
        st.sidebar_peek = true;
        crate::layout::show_all_nav(st);
    });

    resize(cx, 540.);
    assert_eq!(width(cx), theme::sidebar_full_width(), "stays expanded");
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!(!settings(cx).sidebar_collapsed);

    // Click the sidebar toggle button to manually collapse.
    let toggle = cx.debug_bounds("sidebar-toggle").unwrap().center();
    cx.simulate_click(toggle, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(width(cx), theme::rail_w());
    assert!(cx.debug_bounds("sidebar-rail").is_some());
    assert!(settings(cx).sidebar_collapsed);

    // Hovering at the left edge opens the peek overlay while manually collapsed.
    let rail = cx.debug_bounds("sidebar-rail").unwrap().center();
    let edge = gpui::point(gpui::px(2.), rail.y);
    cx.simulate_mouse_move(edge, None, gpui::Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert!(cx.debug_bounds("sidebar-peek").is_some());

    // Click the toggle button again to manually expand back to the full sidebar.
    let toggle = cx.debug_bounds("sidebar-toggle").unwrap().center();
    cx.simulate_click(toggle, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(width(cx), theme::sidebar_full_width());
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!(cx.debug_bounds("sidebar-peek").is_none());
    assert!(!settings(cx).sidebar_collapsed);
}

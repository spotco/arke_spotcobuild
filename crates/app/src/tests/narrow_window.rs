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

    // Dragging smoothly below 100 px and all the way to 0 px never snaps to a rail.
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
    assert_eq!(width(cx), gpui::px(60.));
    assert!((settings(cx).sidebar_width - 60.).abs() < 1e-3);
    assert!(cx.debug_bounds("sidebar-edge").is_some());

    // Widening does not override the custom dragged width.
    resize(cx, 1000.);
    assert_eq!(width(cx), gpui::px(60.));
    assert!((settings(cx).sidebar_width - 60.).abs() < 1e-3);
}

/// Ctrl+B in a narrow window hides the sidebar to 0 px and restores it (persisting the width),
/// and resizing never flips the user's choice.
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

    // Ctrl+B hides the sidebar to 0 px and moves focus back to the folder list.
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(width(cx), gpui::px(0.));
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!((settings(cx).sidebar_width - 0.).abs() < 1e-3);
    assert!(!keys_in_sidebar(cx));

    // Ctrl+B again restores the full sidebar width.
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(width(cx), theme::sidebar_full_width());
    assert!(theme::sidebar_full_width() > gpui::px(0.));
    assert!(settings(cx).sidebar_width < 0.);

    // Resizing wide and back to narrow keeps it expanded.
    resize(cx, 1000.);
    assert_eq!(width(cx), theme::sidebar_full_width());
    resize(cx, 500.);
    assert_eq!(width(cx), theme::sidebar_full_width());
}

/// In a small window the palette stays inside the window and arbitrary tiny widths render cleanly.
#[gpui::test]
fn everything_is_inside_the_smallest_window(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\a"));
    ws.update_in(cx, |ws, window, cx| {
        for at in 1..4 {
            ws.open_tab(PathBuf::from(r"C:\a"), at, true, window, cx);
        }
    });
    resize(cx, 500.);
    assert_eq!(width(cx), theme::sidebar_full_width());

    // Palette stays inside the window even with the full sidebar open.
    cx.simulate_keystrokes("ctrl-shift-t");
    cx.run_until_parked();
    let palette = cx.debug_bounds("location-palette").unwrap();
    assert!(palette.left() > gpui::px(0.) && palette.right() < gpui::px(500.));
    assert!(palette.bottom() <= gpui::px(480.), "{palette:?}");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Hiding the sidebar to 0 px leaves the full width to the pane.
    change(cx, |st| st.sidebar_width = 0.);
    assert_eq!(width(cx), gpui::px(0.));
    assert!(cx.debug_bounds("sidebar-edge").is_some());
}

/// In a narrow (<720 px) window the sidebar starts expanded, clicking the toggle button hides it
/// to 0 px, and Ctrl+B restores it cleanly.
#[gpui::test]
fn toggle_button_and_hover_peek_work_in_a_narrow_window(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\a"));
    change(cx, |st| {
        crate::layout::show_all_nav(st);
    });

    resize(cx, 540.);
    assert_eq!(width(cx), theme::sidebar_full_width(), "stays expanded");
    assert!(cx.debug_bounds("sidebar-rail").is_none());

    // Click the sidebar toggle button to hide to 0 px.
    let toggle = cx.debug_bounds("sidebar-toggle").unwrap().center();
    cx.simulate_click(toggle, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(width(cx), gpui::px(0.));
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    assert!((settings(cx).sidebar_width - 0.).abs() < 1e-3);

    // Ctrl+B restores back to the full sidebar.
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(width(cx), theme::sidebar_full_width());
    assert!(theme::sidebar_full_width() > gpui::px(0.));
    assert!(settings(cx).sidebar_width < 0.);
}

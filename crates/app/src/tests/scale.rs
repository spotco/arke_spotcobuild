// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Interface scale and the resizable sidebar.

use super::*;
use crate::settings::{Settings, SettingsStore};
use crate::theme;
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point, px};

/// The interface scale multiplies every themed size; 100% leaves them alone and
/// out-of-range values are clamped.
#[test]
fn interface_scale_multiplies_themed_sizes() {
    assert!(!theme::set_scale(100), "100% is already the default");
    assert_eq!(theme::h_ctl(), px(32.));
    assert_eq!(theme::sidebar_full_width(), px(248.));
    assert!(theme::set_scale(150));
    assert_eq!(theme::h_ctl(), px(48.));
    assert_eq!(theme::fs_12(), px(18.));
    assert_eq!(theme::icon(), px(24.));
    assert_eq!(theme::sidebar_full_width(), px(372.));
    assert!(theme::set_scale(80));
    assert_eq!(theme::h_row(), px(25.6));
    theme::set_scale(1000);
    assert_eq!(theme::scale_pct(), 150);
    theme::set_scale(1);
    assert_eq!(theme::scale_pct(), 80);
}

/// The text size changes the text and the room it needs: rows and columns grow by what the text
/// does, icons and gaps stay, and smaller text takes no room away. It follows the system's until
/// one is chosen.
#[test]
fn text_size_grows_the_text_and_its_boxes() {
    let icon = theme::icon();
    let gap = theme::s_12();
    let (row, column) = (theme::h_row(), theme::col_modified());
    let tile = crate::explorer::IconSize::default().tile();
    assert!(theme::set_system_text_size(150), "follows the system");
    assert_eq!(theme::fs_14(), px(21.));
    assert_eq!(theme::icon(), icon);
    assert_eq!(theme::s_12(), gap);
    let room = |height: gpui::Pixels, size: gpui::Pixels| height - size;
    assert!(
        room(theme::h_row(), theme::fs_14()) >= room(row, px(14.)),
        "the row keeps its room above and below: {:?}",
        theme::h_row()
    );
    assert_eq!(theme::col_modified(), column * 1.5);
    let grown = crate::explorer::IconSize::default().tile();
    assert_eq!(
        (grown.image, grown.icon, grown.w),
        (tile.image, tile.icon, tile.w)
    );
    assert!(grown.h > tile.h, "two lines of the name fit: {:?}", grown.h);

    assert!(theme::set_text_size(Some(90)), "one of its own");
    assert_eq!(theme::fs_20(), px(18.));
    assert_eq!(theme::h_row(), row, "no less room than usual");
    assert_eq!(theme::col_modified(), column);
    assert!(
        !theme::set_system_text_size(200),
        "the system's no longer counts"
    );
    assert!(theme::set_text_size(None));
    assert_eq!(theme::text_size_pct(), 200);
}

/// The scale and the dragged sidebar width are saved, and old files without them
/// load with the defaults.
#[test]
fn interface_scale_and_sidebar_width_persist() {
    let s = Settings {
        ui_scale: 125,
        sidebar_width: 300.,
        ..Settings::default()
    };
    let json = serde_json::to_string(&s).unwrap();
    let back: Settings = serde_json::from_str(&json).unwrap();
    assert_eq!(back.ui_scale, 125);
    assert!((back.sidebar_width - 300.).abs() < 1e-3);
    let old: Settings = serde_json::from_str(
        r#"{"density":"compact","sidebar_collapsed":true,"sidebar_peek":true}"#,
    )
    .unwrap();
    assert_eq!(old.ui_scale, 100);
    assert!(old.sidebar_width < 0., "omitted sidebar_width uses default sentinel");
    assert!(old.sidebar_collapsed, "legacy key deserializes cleanly");
    assert!(old.sidebar_peek, "legacy key deserializes cleanly");

    // Legacy v5 settings.json with default `"sidebar_width": 0.0` migrates to `-1.0` (default
    // 248 px) so upgrading users do not lose their sidebar.
    let (migrated_default, unread) = crate::settings::decode_noting(
        br#"{"version":5,"sidebar_width":0.0,"sidebar_collapsed":false}"#,
    )
    .unwrap();
    assert!(unread.is_empty(), "{unread:?}");
    assert!(
        migrated_default.sidebar_width < 0.,
        "v5 default 0.0 migrates to default sentinel (-1.0), got {}",
        migrated_default.sidebar_width
    );

    // Legacy v5 settings.json with `"sidebar_collapsed": true` migrates to `0.0` (hidden).
    let (migrated_collapsed, unread) = crate::settings::decode_noting(
        br#"{"version":5,"sidebar_width":0.0,"sidebar_collapsed":true}"#,
    )
    .unwrap();
    assert!(unread.is_empty(), "{unread:?}");
    assert_eq!(migrated_collapsed.sidebar_width, 0.);
    assert!(!migrated_collapsed.sidebar_collapsed);

    // Explicit v6 `sidebar_width: 0.0` is preserved (not overwritten back to `-1.0`).
    let (v6_zero, unread) =
        crate::settings::decode_noting(br#"{"version":6,"sidebar_width":0.0}"#).unwrap();
    assert!(unread.is_empty(), "{unread:?}");
    assert_eq!(v6_zero.sidebar_width, 0.);
}

/// F6 skips a `0 px` hidden sidebar, dragging the sidebar down to `0 px` returns keyboard focus
/// to the active pane, and tiny unrestricted window sizes (`160×120`) render cleanly without
/// panicking.
#[gpui::test]
fn zero_width_sidebar_skips_keyboard_focus_and_tiny_window_renders_cleanly(
    cx: &mut TestAppContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\s", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\s");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\s"));
    cx.run_until_parked();

    let list = view.read_with(cx, gpui::Focusable::focus_handle);
    let sidebar_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            !list.is_focused(window)
                && ws.read(cx).sidebar().read(cx).keys_focused_for_test()
        })
    };

    // Focus the sidebar with F6, then drag its edge all the way down to 0 px -> focus leaves the
    // hidden sidebar back to the active pane.
    cx.simulate_keystrokes("f6");
    cx.run_until_parked();
    assert!(sidebar_focused(cx), "F6 focuses visible sidebar");
    let edge_x = cx.debug_bounds("sidebar-edge").unwrap().center().x;
    cx.simulate_mouse_down(point(edge_x, px(300.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(px(0.), px(300.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.simulate_mouse_up(point(px(0.), px(300.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(theme::sidebar_full_width(), px(0.));
    assert!(
        !sidebar_focused(cx),
        "dragging sidebar to 0 px must move focus out of the hidden sidebar"
    );

    // Pressing F6 repeatedly while sidebar is 0 px must never focus the hidden sidebar.
    for _ in 0..6 {
        cx.simulate_keystrokes("f6");
        cx.run_until_parked();
        assert!(
            !sidebar_focused(cx),
            "F6 must skip 0 px hidden sidebar"
        );
    }

    // Unrestricted tiny window size (160×120) renders without panicking with both hidden and narrow
    // sidebar widths, and the resize edge remains within viewport bounds.
    cx.simulate_resize(gpui::size(px(160.), px(120.)));
    cx.run_until_parked();
    let edge = cx.debug_bounds("sidebar-edge").expect("edge stays drawn");
    assert!(edge.right() <= px(160.) + px(1.), "edge stays reachable: {edge:?}");

    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.sidebar_width = 248., cx));
    });
    cx.run_until_parked();
    let edge = cx.debug_bounds("sidebar-edge").expect("edge stays drawn");
    assert!(
        edge.right() <= px(160.) + px(1.),
        "edge clamps into narrow viewport: {edge:?}"
    );
}

/// Changing the scale in the settings store resizes the open window right away.
#[gpui::test]
fn changing_the_interface_scale_applies_live(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\s", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\s");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\s"));
    cx.run_until_parked();
    let row_before = view.update(cx, |v, _| v.row_height());
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.ui_scale = 150, cx));
    });
    cx.run_until_parked();
    assert_eq!(theme::scale_pct(), 150);
    let row_after = view.update(cx, |v, _| v.row_height());
    assert_eq!(row_after, row_before * 1.5);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.ui_scale = 80, cx));
    });
    cx.run_until_parked();
    assert_eq!(theme::scale_pct(), 80);
}

/// Dragging the sidebar's right edge smoothly resizes it to any width (including arbitrarily
/// narrow and `0 px`, with no minimum width clamp or snap-to-rail) and saves the width; a
/// double-click on the edge brings the default back.
#[gpui::test]
fn sidebar_edge_drag_resizes_and_double_click_resets(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\s", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\s");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\s"));
    cx.run_until_parked();
    let saved = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.sidebar_width)
    };
    let drag_to = |cx: &mut VisualTestContext, x: f32| {
        let edge_x = cx
            .debug_bounds("sidebar-edge")
            .expect("sidebar edge is drawn")
            .center()
            .x;
        let edge = point(edge_x, px(300.));
        cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(px(x), px(300.)),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(point(px(x), px(300.)), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };
    assert_eq!(theme::sidebar_full_width(), px(248.));
    drag_to(cx, 300.);
    assert_eq!(theme::sidebar_full_width(), px(300.));
    assert!((saved(cx) - 300.).abs() < 1e-3);

    // Narrower than old 180 px minimum: tracks smoothly without clamping or snapping to a rail.
    drag_to(cx, 130.);
    assert_eq!(theme::sidebar_full_width(), px(130.));
    assert_eq!(theme::sidebar_width(), px(130.));
    assert!(!theme::sidebar_collapsed());

    // Very narrow (60 px) and all the way down to 0 px: never collapses to a rail.
    drag_to(cx, 60.);
    assert_eq!(theme::sidebar_full_width(), px(60.));
    assert!((saved(cx) - 60.).abs() < 1e-3);
    assert!(!theme::sidebar_collapsed());

    drag_to(cx, 0.);
    assert_eq!(theme::sidebar_full_width(), px(0.));
    assert_eq!(theme::sidebar_width(), px(0.));
    assert!((saved(cx) - 0.).abs() < 1e-3);

    // Dragging back open from 0 px works smoothly, and wide widths (> 420 px) are unrestricted.
    drag_to(cx, 520.);
    assert_eq!(theme::sidebar_full_width(), px(520.));
    assert!((saved(cx) - 520.).abs() < 1e-3);

    let edge = point(
        cx.debug_bounds("sidebar-edge").unwrap().center().x,
        px(300.),
    );
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: edge,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: edge,
            modifiers: Modifiers::none(),
            click_count,
        });
    }
    cx.run_until_parked();
    assert_eq!(theme::sidebar_full_width(), px(248.));
    assert!(saved(cx) < 0., "double-click resets to default sentinel");
}

/// Smooth arbitrary sidebar drag down to 0 px and back open without ever entering a collapsed rail.
#[gpui::test]
fn the_sidebar_edge_collapses_and_expands_the_sidebar(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\s", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\s");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\s"));
    cx.run_until_parked();
    let none = Modifiers::none();
    let y = px(300.);
    let saved = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.sidebar_width)
    };
    let edge = |cx: &mut VisualTestContext| {
        cx.debug_bounds("sidebar-edge")
            .expect("the edge is drawn")
            .center()
            .x
    };
    assert_eq!(theme::sidebar_full_width(), px(248.));

    let at = edge(cx);
    cx.simulate_mouse_down(point(at, y), MouseButton::Left, none);
    cx.simulate_mouse_move(point(px(150.), y), Some(MouseButton::Left), none);
    cx.run_until_parked();
    assert_eq!(theme::sidebar_width(), px(150.));
    cx.simulate_mouse_move(point(px(60.), y), Some(MouseButton::Left), none);
    cx.run_until_parked();
    assert_eq!(theme::sidebar_width(), px(60.));
    assert!(cx.debug_bounds("sidebar-rail").is_none(), "no icon rail");
    cx.simulate_mouse_move(point(px(0.), y), Some(MouseButton::Left), none);
    cx.run_until_parked();
    assert_eq!(theme::sidebar_width(), px(0.));
    cx.simulate_mouse_up(point(px(0.), y), MouseButton::Left, none);
    cx.run_until_parked();
    assert!(
        !ws.update(cx, |ws, _| ws.dividers.sidebar),
        "the drag ended"
    );
    assert!((saved(cx) - 0.).abs() < 1e-3);

    // Drag back open smoothly from 0 px to 300 px.
    let at = edge(cx);
    cx.simulate_mouse_down(point(at, y), MouseButton::Left, none);
    cx.simulate_mouse_move(point(px(300.), y), Some(MouseButton::Left), none);
    cx.run_until_parked();
    assert_eq!(theme::sidebar_width(), px(300.));
    cx.simulate_mouse_up(point(px(300.), y), MouseButton::Left, none);
    cx.run_until_parked();
    assert!((saved(cx) - 300.).abs() < 1e-3);

    // Ctrl+B toggles between 0 px and saved width (300 px) without entering a rail.
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(theme::sidebar_width(), px(0.));
    assert!(cx.debug_bounds("sidebar-rail").is_none());
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    assert_eq!(theme::sidebar_width(), px(300.));
}

/// The paper's gap to the window's right and bottom edges and its corner radius follow the
/// density (#429): about Edge's by default, thinner when compact, the old roomy look when
/// comfortable.
#[gpui::test]
fn density_sets_the_gaps_around_the_paper(cx: &mut TestAppContext) {
    use crate::settings::Density;
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\g", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\g");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\g"));
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    cx.run_until_parked();
    for (density, gap, radius) in [
        (Density::Standard, 4., 8.),
        (Density::Compact, 2., 6.),
        (Density::Comfortable, 8., 12.),
    ] {
        cx.update(|_, cx| {
            SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.density = density, cx));
        });
        cx.run_until_parked();
        let paper = cx.debug_bounds("paper").expect("paper drawn");
        let window = cx.update(|window, _| window.viewport_size());
        let right = window.width - paper.right();
        let bottom = window.height - paper.bottom();
        assert!(
            (right - px(gap)).abs() < px(0.5),
            "{density:?}: right {right:?}"
        );
        assert!(
            (bottom - px(gap)).abs() < px(0.5),
            "{density:?}: bottom {bottom:?}"
        );
        assert_eq!(theme::paper_gap(), px(gap), "{density:?}");
        assert_eq!(theme::r_paper(), px(radius), "{density:?}");
    }
}

// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Headless GPUI integration tests for recursive binary docking panes (`workspace/dock.rs`):
//! L-shape and 2x2 grids, independent per-pane tab strips, horizontal and vertical splitters,
//! active-pane focus cycling, tab close & leaf collapse, cross-pane file transfer, session
//! persistence & legacy migration, and narrow-window clamping safety.

use gpui::{Bounds, Modifiers, MouseButton, Pixels, point, px, size};

use super::*;
use crate::settings::{Session, SessionDock, SessionDockNode, SessionSplit, SessionTab};
use crate::workspace::{DockAxis, DockNode, DockSplitId, DockZone};

fn p(path: &str) -> PathBuf {
    PathBuf::from(path)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn wait_active(ws: &Entity<Workspace>, cx: &mut VisualTestContext, path: &str) {
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, path, loaded(path));
    settle(cx);
}

fn folders(dirs: &[&str]) -> Arc<FakeFs> {
    let fs = FakeFs::new();
    for dir in dirs {
        fs.insert_dir(*dir, vec![file("sample.txt", 42), super::dir("sub")]);
        fs.insert_dir(Path::new(dir).join("sub"), vec![file("nested.txt", 10)]);
    }
    fs
}

fn dock_window<'a>(
    cx: &'a mut TestAppContext,
    dirs: &[&str],
    width: f32,
    height: f32,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (ws, cx) = setup_workspace(cx, folders(dirs), dirs[0]);
    cx.simulate_resize(size(px(width), px(height)));
    wait_active(&ws, cx, dirs[0]);
    (ws, cx)
}

fn leak_selector(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

fn bounds_of(cx: &mut VisualTestContext, selector: String) -> Bounds<Pixels> {
    let key = leak_selector(selector);
    cx.debug_bounds(key)
        .unwrap_or_else(|| panic!("expected debug_bounds for `{key}`"))
}

fn active_folder(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.update(cx, |ws, cx| {
        ws.active_view()
            .read(cx)
            .display_path()
            .map_or_default(|path| path.display().to_string())
    })
}

fn pane_folders(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.update(cx, |ws, cx| {
        ws.pane_views()
            .into_iter()
            .map(|v| {
                v.read(cx)
                    .display_path()
                    .map_or_default(|path| path.display().to_string())
            })
            .collect()
    })
}

fn collect_split_ids(node: &DockNode, out: &mut Vec<(DockSplitId, DockAxis)>) {
    if let DockNode::Split {
        id,
        axis,
        first,
        second,
        ..
    } = node
    {
        out.push((*id, *axis));
        collect_split_ids(first, out);
        collect_split_ids(second, out);
    }
}

/// Builds an L-shape (top-left, bottom-left, full-height right) and a 2x2 grid (4 panes, mixed
/// horizontal + vertical splits) and checks that rendered leaf bounds match the tree topology.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn renders_l_shape_and_2x2_grid_geometry(cx: &mut TestAppContext) {
    let dirs = [r"C:\tl", r"C:\tr", r"C:\bl", r"C:\br"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);

    // Split horizontally -> [tl | tr].
    let (tl, tr) = ws.update_in(cx, |ws, window, cx| {
        let tl = ws.promote_to_dock(cx);
        let tr = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\tr")), window, cx)
            .expect("split right");
        (tl, tr)
    });
    wait_active(&ws, cx, r"C:\tr");

    // Focus top-left and split vertically -> L-shape: [tl / bl | tr].
    let bl = ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(tl, window, cx);
        ws.split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\bl")), window, cx)
            .expect("split bottom-left")
    });
    wait_active(&ws, cx, r"C:\bl");

    assert_eq!(pane_folders(&ws, cx), [r"C:\tl", r"C:\bl", r"C:\tr"]);
    let upper_left = bounds_of(cx, format!("dock-leaf-{}", tl.0));
    let lower_left = bounds_of(cx, format!("dock-leaf-{}", bl.0));
    let right_col = bounds_of(cx, format!("dock-leaf-{}", tr.0));
    assert!(
        upper_left.bottom() <= lower_left.top() + px(2.),
        "tl above bl: {upper_left:?} {lower_left:?}"
    );
    assert!(
        upper_left.right() <= right_col.left() + px(2.),
        "tl left of tr: {upper_left:?} {right_col:?}"
    );
    assert!(
        right_col.size.height > upper_left.size.height + px(50.),
        "tr spans full height"
    );

    // Focus right and split vertically -> 2x2 grid: [tl / bl | tr / br].
    let br = ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(tr, window, cx);
        ws.split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\br")), window, cx)
            .expect("split bottom-right")
    });
    wait_active(&ws, cx, r"C:\br");

    assert_eq!(
        pane_folders(&ws, cx),
        [r"C:\tl", r"C:\bl", r"C:\tr", r"C:\br"]
    );
    let [first_pane, second_pane, third_pane, fourth_pane] =
        [tl, bl, tr, br].map(|leaf| bounds_of(cx, format!("dock-leaf-{}", leaf.0)));
    assert!(
        third_pane.bottom() <= fourth_pane.top() + px(2.),
        "tr above br"
    );
    assert!(
        second_pane.right() <= fourth_pane.left() + px(2.),
        "bl left of br"
    );
    assert!((first_pane.size.height - third_pane.size.height).abs() < px(4.));

    // DockBoundsCache records the outer area and all 4 leaves for Slice 3B hit-testing.
    ws.update(cx, |ws, _| {
        let cache = ws.dock_bounds();
        let cache = cache.borrow();
        assert!(cache.area().is_some());
        assert_eq!(cache.iter_leaves().count(), 4);
        assert_eq!(cache.leaf_bounds(br), Some(fourth_pane));
        assert_eq!(
            cache.leaf_at(fourth_pane.center()).map(|(id, _)| id),
            Some(br)
        );
    });
}

/// Every docked leaf renders its own tab strip (`dock-tab-strip-<id>`), supports opening and
/// switching tabs independently without altering sibling panes, and scopes Ctrl+Tab to the
/// active leaf.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn per_pane_tab_strips_switch_independently(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c", r"C:\d"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (left, right) = ws.update_in(cx, |ws, window, cx| {
        let left = ws.promote_to_dock(cx);
        let right = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("split right");
        (left, right)
    });
    wait_active(&ws, cx, r"C:\b");

    // Both leaves render their own tab strip.
    let strip_l = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    let strip_r = bounds_of(cx, format!("dock-tab-strip-{}", right.0));
    assert!(strip_l.right() <= strip_r.left() + px(2.));

    // Click `+` on the left leaf's strip to open a second tab inside the left leaf and navigate it.
    let add_l = bounds_of(cx, format!("dock-leaf-new-tab-{}", left.0));
    cx.simulate_mouse_down(add_l.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(add_l.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    ws.update(cx, |ws, cx| {
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\c"), NavKind::New, cx));
    });
    wait_active(&ws, cx, r"C:\c");

    // Left leaf now shows C:\c while right leaf stayed untouched on C:\b.
    assert_eq!(pane_folders(&ws, cx), [r"C:\c", r"C:\b"]);

    // Click the first tab in the left leaf's strip -> switches left leaf back to C:\a.
    let first_left_tab_id = ws.update(cx, |ws, _| ws.dock().unwrap().leaf_tabs(left).unwrap()[0]);
    let tab_btn = bounds_of(cx, format!("dock-tab-{first_left_tab_id}"));
    cx.simulate_mouse_down(tab_btn.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(tab_btn.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\b"]);

    // Ctrl+Tab cycles tabs within the active (left) leaf without touching right.
    cx.simulate_keystrokes("ctrl-tab");
    settle(cx);
    assert_eq!(pane_folders(&ws, cx), [r"C:\c", r"C:\b"]);
}

/// Dragging horizontal and vertical splitters resizes docked panes accurately, and double-clicking
/// a splitter resets its ratio to 0.5.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn splitters_drag_and_double_click_reset(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (tl, tr, bl) = ws.update_in(cx, |ws, window, cx| {
        let tl = ws.promote_to_dock(cx);
        let tr = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("right");
        ws.activate_dock_leaf(tl, window, cx);
        let bl = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\c")), window, cx)
            .expect("bottom");
        (tl, tr, bl)
    });
    wait_active(&ws, cx, r"C:\c");

    let mut splits = Vec::new();
    ws.update(cx, |ws, _| {
        collect_split_ids(&ws.dock().unwrap().root, &mut splits);
    });
    let h_split = splits
        .iter()
        .find(|(_, axis)| *axis == DockAxis::Horizontal)
        .expect("horizontal split")
        .0;
    let v_split = splits
        .iter()
        .find(|(_, axis)| *axis == DockAxis::Vertical)
        .expect("vertical split")
        .0;

    // Drag horizontal splitter right by 150px.
    let left_before = bounds_of(cx, format!("dock-leaf-{}", tl.0));
    let right_before = bounds_of(cx, format!("dock-leaf-{}", tr.0));
    let h_handle = bounds_of(cx, format!("dock-splitter-{}", h_split.0));
    let start = h_handle.center();
    let end = point(start.x + px(150.), start.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    settle(cx);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
    settle(cx);
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    settle(cx);

    let left_after = bounds_of(cx, format!("dock-leaf-{}", tl.0));
    let right_after = bounds_of(cx, format!("dock-leaf-{}", tr.0));
    assert!(
        left_after.size.width > left_before.size.width + px(80.),
        "left widened: {left_before:?} -> {left_after:?}"
    );
    assert!(
        right_after.size.width < right_before.size.width - px(80.),
        "right narrowed: {right_before:?} -> {right_after:?}"
    );

    // Double-click horizontal splitter -> resets ratio to 0.5.
    let h_handle = bounds_of(cx, format!("dock-splitter-{}", h_split.0));
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: h_handle.center(),
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(h_handle.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    let h_ratio = ws.update(cx, |ws, _| ws.dock().unwrap().split_ratio(h_split).unwrap());
    assert!(
        (h_ratio - 0.5).abs() < 1e-3,
        "expected 0.5 reset, got {h_ratio}"
    );

    // Drag vertical splitter down by 100px.
    let lower_before = bounds_of(cx, format!("dock-leaf-{}", bl.0));
    let v_handle = bounds_of(cx, format!("dock-splitter-{}", v_split.0));
    let v_start = v_handle.center();
    let v_end = point(v_start.x, v_start.y + px(100.));
    cx.simulate_mouse_down(v_start, MouseButton::Left, Modifiers::none());
    settle(cx);
    cx.simulate_mouse_move(v_end, Some(MouseButton::Left), Modifiers::none());
    settle(cx);
    cx.simulate_mouse_up(v_end, MouseButton::Left, Modifiers::none());
    settle(cx);

    let lower_after = bounds_of(cx, format!("dock-leaf-{}", bl.0));
    assert!(
        lower_after.size.height < lower_before.size.height - px(50.),
        "bottom shrunk: {lower_before:?} -> {lower_after:?}"
    );
}

/// Active-pane focus ring and keyboard pane cycling visit every docked leaf cleanly.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn focus_ring_and_keyboard_cycling_across_3_panes(cx: &mut TestAppContext) {
    let dirs = [r"C:\p1", r"C:\p2", r"C:\p3"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (l1, _l2, _l3) = ws.update_in(cx, |ws, window, cx| {
        let l1 = ws.promote_to_dock(cx);
        let l2 = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\p2")), window, cx)
            .expect("p2");
        let l3 = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\p3")), window, cx)
            .expect("p3");
        ws.activate_dock_leaf(l1, window, cx);
        (l1, l2, l3)
    });
    wait_active(&ws, cx, r"C:\p1");

    // Reading order: p1 (0), p2 (1), p3 (2).
    assert_eq!(active_folder(&ws, cx), r"C:\p1");
    assert_eq!(ws.update(cx, |ws, _| ws.active_pane()), 0);

    // Cycle forward through all 3 leaves and back to start.
    ws.update_in(cx, |ws, window, cx| ws.focus_next_pane(true, window, cx));
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\p2");
    assert_eq!(ws.update(cx, |ws, _| ws.active_pane()), 1);

    ws.update_in(cx, |ws, window, cx| ws.focus_next_pane(true, window, cx));
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\p3");
    assert_eq!(ws.update(cx, |ws, _| ws.active_pane()), 2);

    ws.update_in(cx, |ws, window, cx| ws.focus_next_pane(true, window, cx));
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\p1");
    assert_eq!(ws.update(cx, |ws, _| ws.active_pane()), 0);

    // Tab steps through the docked file lists in order.
    cx.simulate_keystrokes("tab");
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\p2");
    cx.simulate_keystrokes("tab");
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\p3");

    // Clicking leaf 1 brings focus back to p1.
    let b1 = bounds_of(cx, format!("dock-leaf-{}", l1.0));
    cx.simulate_mouse_down(b1.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(b1.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\p1");
}

/// Closing tabs selects the leaf's next tab; closing the last tab of a leaf collapses that pane;
/// collapsing down to 1 leaf restores single-pane mode cleanly (`dock.is_none()`).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn close_tabs_and_collapse_back_to_single_pane(cx: &mut TestAppContext) {
    let dirs = [r"C:\one", r"C:\two", r"C:\three", r"C:\extra"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (l1, _l2, l3) = ws.update_in(cx, |ws, window, cx| {
        let l1 = ws.promote_to_dock(cx);
        let l2 = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\two")), window, cx)
            .expect("l2");
        let l3 = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\three")), window, cx)
            .expect("l3");
        (l1, l2, l3)
    });
    wait_active(&ws, cx, r"C:\three");

    // Add a second tab to l3 (`C:\extra`), so l3 has [C:\three, C:\extra].
    ws.update_in(cx, |ws, window, cx| {
        ws.new_tab_in_leaf(l3, window, cx);
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\extra"), NavKind::New, cx));
    });
    wait_active(&ws, cx, r"C:\extra");
    assert_eq!(ws.update(cx, |ws, _| ws.dock().unwrap().leaf_count()), 3);

    // Close active tab (`C:\extra`) -> l3 stays open and switches to `C:\three`.
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().unwrap().leaf_count()), 3);
    assert_eq!(active_folder(&ws, cx), r"C:\three");

    // Close last tab of l3 (`C:\three`) -> l3 collapses, 2 leaves remain (`C:\one`, `C:\two`).
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().unwrap().leaf_count()), 2);
    assert_eq!(pane_folders(&ws, cx), [r"C:\one", r"C:\two"]);

    // Close last tab of l2 (`C:\two`) -> collapses back to normal single-pane mode!
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert!(
        ws.update(cx, |ws, _| ws.dock().is_none()),
        "single remaining leaf must collapse dock to None"
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\one"]);
    assert!(
        cx.debug_bounds(leak_selector(format!("dock-tab-strip-{}", l1.0)))
            .is_none()
    );

    // Ctrl+Shift+T reopens the last closed tab cleanly.
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    assert_eq!(active_folder(&ws, cx), r"C:\two");
}

/// Drag-and-drop file transfer works between any two of 3+ docked panes, and `dock_tab_onto_root`
/// docks a tab onto the outer edge of the workspace.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn file_dnd_between_any_pair_of_docked_panes(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\src", vec![super::dir("sub"), file("only_src.txt", 42)]);
    fs.insert_dir(r"C:\mid", vec![file("mid.txt", 12)]);
    fs.insert_dir(r"C:\dst", vec![file("dst.txt", 12)]);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), r"C:\src");
    cx.simulate_resize(size(px(1400.), px(800.)));
    wait_active(&ws, cx, r"C:\src");

    ws.update_in(cx, |ws, window, cx| {
        ws.open_tab(p(r"C:\mid"), 1, true, window, cx);
    });
    wait_active(&ws, cx, r"C:\mid");

    // Promote and dock `C:\mid` onto outer right edge, then open `C:\dst` and dock it below `mid`
    // via `dock_tab_onto_leaf`.
    ws.update_in(cx, |ws, window, cx| {
        let leaf = ws.promote_to_dock(cx);
        let mid_tab = ws.dock().unwrap().leaf_tabs(leaf).unwrap()[1];
        let mid_leaf = ws
            .dock_tab_onto_root(mid_tab, DockZone::Right, window, cx)
            .expect("dock onto outer right");
        let dst_tab = ws.new_tab_in_leaf(mid_leaf, window, cx);
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\dst"), NavKind::New, cx));
        ws.dock_tab_onto_leaf(dst_tab, mid_leaf, DockZone::Bottom, window, cx)
            .expect("dock dst below mid");
    });
    wait_active(&ws, cx, r"C:\dst");

    let views = ws.update(cx, |ws, _| ws.pane_views());
    assert_eq!(views.len(), 3);
    wait_until(cx, &views[0], "src loaded", loaded(r"C:\src"));
    wait_until(cx, &views[1], "mid loaded", loaded(r"C:\mid"));
    wait_until(cx, &views[2], "dst loaded", loaded(r"C:\dst"));

    // Select `only_src.txt` (row 1, after directory `sub`) in pane 0 and drop onto pane 2 (`C:\dst`).
    let src_file = p(r"C:\src\only_src.txt");
    cx.update(|window, cx| {
        views[0].update(cx, |v, cx| {
            let down = gpui::MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(10.), px(10.)),
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            };
            v.on_row_mouse_down_for_test(1, &down, window, cx);
        });
    });
    let dragged = crate::explorer::DraggedFiles::from_list(views[0].downgrade(), 1);
    cx.update(|window, cx| {
        crate::explorer::drop_for_test(
            &dragged,
            crate::explorer::drop_policy::Target::Folder(
                crate::explorer::drop_policy::Role::ListBackground,
            ),
            Some(p(r"C:\dst")),
            window,
            cx,
        );
    });
    wait_shell("move between docked panes", || !shell.ops().is_empty());

    let ops = shell.ops();
    assert!(
        ops.iter().any(|op| matches!(
            op,
            FileOp::Move { sources, dest } | FileOp::Copy { sources, dest }
                if sources == std::slice::from_ref(&src_file) && *dest == p(r"C:\dst")
        )),
        "expected file op from pane 0 to pane 2, got {ops:?}"
    );
}

/// Backward-compatible migration of legacy 1-pane, legacy 2-pane `SessionSplit`, and malformed
/// `dock` JSON.
#[test]
fn legacy_session_migration_and_malformed_dock() {
    let legacy_one = r#"{"tabs":[{"panes":["C:\\a"]}],"active":0}"#;
    let parsed_one: Session = serde_json::from_str(legacy_one).expect("legacy 1-pane");
    assert!(parsed_one.dock.is_none());
    assert!(parsed_one.split.is_none());

    let legacy_two = r#"{
        "tabs":[{"panes":["C:\\a"]},{"panes":["C:\\b"]}],
        "active":1,
        "split":{"right_from":1,"shown":[0,1],"ratio":0.4}
    }"#;
    let parsed_two: Session = serde_json::from_str(legacy_two).expect("legacy 2-pane");
    assert!(parsed_two.dock.is_none());
    assert_eq!(
        parsed_two.split,
        Some(SessionSplit {
            right_from: 1,
            shown: [0, 1],
            ratio: 0.4,
            synced: false,
            other: serde_json::Map::new(),
        })
    );

    let malformed = r#"{"tabs":[{"panes":["C:\\a"]}],"active":0,"dock":{"kind":"bogus"}}"#;
    let parsed_bad: Session = serde_json::from_str(malformed).expect("lenient dock");
    assert!(parsed_bad.dock.is_none());
}

/// Full round-trip save/restore of a 2x2 nested `SessionDock` tree (including ratios, per-leaf
/// tabs, active tabs, and active leaf).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn session_2x2_dock_round_trip(cx: &mut TestAppContext) {
    let dirs = [r"C:\tl1", r"C:\tl2", r"C:\bl", r"C:\tr", r"C:\br"];
    let fs = folders(&dirs);
    let session = Session {
        tabs: dirs
            .iter()
            .map(|dir| SessionTab {
                panes: vec![p(dir)],
                active_pane: 0,
                ratio: 0.5,
                pinned: false,
                name: None,
                synced: false,
                home: false,
                page: None,
                expanded: Vec::new(),
                searches: Vec::new(),
                other: serde_json::Map::new(),
            })
            .collect(),
        active: 2,
        workspace: None,
        split: None,
        dock: Some(SessionDock {
            root: SessionDockNode::Split {
                axis: DockAxis::Horizontal,
                ratio: 0.4,
                first: Box::new(SessionDockNode::Split {
                    axis: DockAxis::Vertical,
                    ratio: 0.6,
                    first: Box::new(SessionDockNode::Leaf {
                        tabs: vec![0, 1],
                        active: 1,
                    }),
                    second: Box::new(SessionDockNode::Leaf {
                        tabs: vec![2],
                        active: 0,
                    }),
                }),
                second: Box::new(SessionDockNode::Split {
                    axis: DockAxis::Vertical,
                    ratio: 0.35,
                    first: Box::new(SessionDockNode::Leaf {
                        tabs: vec![3],
                        active: 0,
                    }),
                    second: Box::new(SessionDockNode::Leaf {
                        tabs: vec![4],
                        active: 0,
                    }),
                }),
            },
            active_leaf: 1,
            other: serde_json::Map::new(),
        }),
        other: serde_json::Map::new(),
    };

    let json = serde_json::to_string(&session).expect("serialize dock session");
    let decoded: Session = serde_json::from_str(&json).expect("deserialize dock session");
    assert_eq!(decoded, session);

    arke_core::fs::mark_ui_thread();
    rust_i18n::set_locale("en");
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::text_input::bind_keys(cx);
        crate::explorer::bind_keys(cx);
        crate::workspace::bind_keys(cx);
    });
    let services = Services {
        fs,
        shell: Arc::new(FakeShell::default()),
        remotes: crate::remote_shell::test_remotes(),
    };
    let restore = decoded.clone();
    let (ws, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(
            services,
            p(r"C:\tl1"),
            false,
            Some(restore),
            None,
            Instant::now(),
            window,
            cx,
        )
    });
    settle(cx);

    assert_eq!(
        pane_folders(&ws, cx),
        [r"C:\tl2", r"C:\bl", r"C:\tr", r"C:\br"]
    );
    assert_eq!(active_folder(&ws, cx), r"C:\bl");
    let snap = ws.update(cx, |ws, cx| ws.session_snapshot(cx));
    assert_eq!(snap, decoded);
}

/// Resizing a 2x2 docked grid down to 480x360 and 400x300 clamps split ratios gracefully without
/// panicking or producing non-positive leaf bounds.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn narrow_window_2x2_grid_clamps_without_crashing(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c", r"C:\d"];
    let (ws, cx) = dock_window(cx, &dirs, 1200., 800.);

    let (tl, tr, bl, br) = ws.update_in(cx, |ws, window, cx| {
        let tl = ws.promote_to_dock(cx);
        let tr = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("tr");
        ws.activate_dock_leaf(tl, window, cx);
        let bl = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\c")), window, cx)
            .expect("bl");
        ws.activate_dock_leaf(tr, window, cx);
        let br = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\d")), window, cx)
            .expect("br");
        (tl, tr, bl, br)
    });
    wait_active(&ws, cx, r"C:\d");

    for (w, h) in [(480., 360.), (400., 300.)] {
        cx.simulate_resize(size(px(w), px(h)));
        settle(cx);
        for leaf in [tl, tr, bl, br] {
            let b = bounds_of(cx, format!("dock-leaf-{}", leaf.0));
            assert!(
                b.size.width > px(0.) && b.size.height > px(0.),
                "leaf {leaf:?} collapsed at {w}x{h}: {b:?}"
            );
        }
    }
}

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
    let first_left_tab_id = ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap()[0]);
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
        collect_split_ids(&ws.dock().root, &mut splits);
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
    let h_ratio = ws.update(cx, |ws, _| ws.dock().split_ratio(h_split).unwrap());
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
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 3);

    // Close active tab (`C:\extra`) -> l3 stays open and switches to `C:\three`.
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 3);
    assert_eq!(active_folder(&ws, cx), r"C:\three");

    // Close last tab of l3 (`C:\three`) -> l3 collapses, 2 leaves remain (`C:\one`, `C:\two`).
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(pane_folders(&ws, cx), [r"C:\one", r"C:\two"]);

    // Close last tab of l2 (`C:\two`) -> collapses back to 1-leaf always-dock mode!
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_count()),
        1,
        "single remaining leaf stays in always-on dock tree"
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\one"]);
    assert!(
        cx.debug_bounds(leak_selector(format!("dock-tab-strip-{}", l1.0)))
            .is_some(),
        "single remaining leaf keeps its per-pane dock tab strip"
    );

    // ReopenClosedTab reopens the last closed tab cleanly.
    cx.dispatch_action(crate::workspace::ReopenClosedTab);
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
        let mid_tab = ws.dock().leaf_tabs(leaf).unwrap()[1];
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
            synced: false,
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

// --- Slice 3B: Drag-to-dock overlay, compass, outer edges, center merge, reorder, tear-off ---

fn move_drag(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
    settle(cx);
}

fn begin_drag(cx: &mut VisualTestContext, selector: String) {
    let at = bounds_of(cx, selector).center();
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    move_drag(cx, at + point(px(12.), px(1.)));
    cx.update(|_, cx| assert!(cx.has_active_drag(), "tab drag should be active"));
}

fn drop_drag(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
    move_drag(cx, at);
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx);
}

fn open_more_tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext, dirs: &[&str]) {
    for dir in dirs {
        ws.update_in(cx, |ws, window, cx| {
            let at = ws.tab_views().count();
            ws.open_tab(p(dir), at, true, window, cx);
        });
        wait_active(ws, cx, dir);
    }
}

fn workspaces_open(cx: &VisualTestContext) -> Vec<gpui::WindowHandle<Workspace>> {
    cx.windows()
        .into_iter()
        .filter_map(|w| w.downcast::<Workspace>())
        .collect()
}

fn assert_dock_invariants(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        let total_tabs = ws.tab_views().count();
        assert!(total_tabs >= 1, "workspace must keep at least 1 tab");
        let dock = ws.dock();
        {
            let leaves = dock.leaves();
            assert!(!leaves.is_empty(), "dock tree must hold >= 1 leaf");
            assert!(
                leaves.contains(&dock.active_leaf),
                "active_leaf {:?} missing from {leaves:?}",
                dock.active_leaf
            );
            let mut seen = std::collections::HashSet::new();
            for leaf in &leaves {
                let tabs = dock.leaf_tabs(*leaf).expect("leaf tabs");
                assert!(!tabs.is_empty(), "empty leaf {leaf:?}");
                let active = dock.active_tab_of(*leaf).expect("leaf active tab");
                assert!(tabs.contains(&active), "leaf active tab not in tabs");
                for &id in tabs {
                    assert!(seen.insert(id), "duplicate tab id {id} in dock tree");
                }
            }
            assert_eq!(
                seen.len(),
                total_tabs,
                "dock tree tab count must equal workspace tab count"
            );
            assert_eq!(ws.pane_views().len(), leaves.len());
            // Active view should match the active leaf's active folder.
            assert!(ws.active_view().read(cx).display_path().is_some());
        }
    });
}

/// Dragging tabs onto the overlay builds a 2-pane split, 3-pane L-shape, and 4-pane 2x2 grid
/// across Left, Right, Top, and Bottom zones, showing and hiding the compass & landing preview.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn drag_to_dock_builds_2_pane_l_shape_and_2x2_grid_via_overlay(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c", r"C:\d"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Horizontal,
                cx,
            );
        });
    });
    settle(cx);
    open_more_tabs(&ws, cx, &dirs[1..]);

    // 1) Single-pane -> 2-pane via overlay Right edge drag.
    let area = ws.update(cx, |ws, _| ws.dock_bounds().borrow().area().unwrap());
    let tab1_id = ws.read_with(cx, |ws, _| ws.dock().all_tab_ids()[1]);
    begin_drag(cx, format!("dock-tab-{tab1_id}"));
    let right_pt = point(area.right() - px(60.), area.center().y);
    move_drag(cx, right_pt);
    assert!(cx.debug_bounds("split-drop-zone").is_some());
    assert!(cx.debug_bounds("dock-compass").is_some());
    assert!(cx.debug_bounds("dock-landing-preview").is_some());
    drop_drag(cx, right_pt);

    assert!(cx.debug_bounds("dock-landing-preview").is_none());
    assert!(cx.debug_bounds("dock-compass").is_none());
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_dock_invariants(&ws, cx);
    let leaves_2 = ws.update(cx, |ws, _| ws.dock().leaves());
    let (left_leaf, right_leaf) = (leaves_2[0], leaves_2[1]);
    assert_eq!(pane_folders(&ws, cx), [r"C:\d", r"C:\b"]);

    // 2) 2-pane -> 3-pane L-shape: drag `C:\c` (from left leaf) onto left leaf's Bottom compass.
    let c_tab_id = ws.update(cx, |ws, _| ws.dock().leaf_tabs(left_leaf).unwrap()[1]);
    let left_bounds = bounds_of(cx, format!("dock-leaf-{}", left_leaf.0));
    begin_drag(cx, format!("dock-tab-{c_tab_id}"));
    move_drag(cx, left_bounds.center());
    assert!(cx.debug_bounds("dock-compass").is_some());
    let bottom_cell = bounds_of(cx, "dock-compass-bottom".to_owned());
    move_drag(cx, bottom_cell.center());
    assert!(cx.debug_bounds("dock-landing-preview").is_some());
    drop_drag(cx, bottom_cell.center());

    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 3);
    assert_dock_invariants(&ws, cx);

    // 3) 3-pane -> 4-pane 2x2 grid: drag `C:\a` (from left leaf) onto right leaf's Top compass.
    let a_tab_id = ws.update(cx, |ws, _| ws.dock().leaf_tabs(left_leaf).unwrap()[0]);
    let right_bounds = bounds_of(cx, format!("dock-leaf-{}", right_leaf.0));
    begin_drag(cx, format!("dock-tab-{a_tab_id}"));
    move_drag(cx, right_bounds.center());
    let top_cell = bounds_of(cx, "dock-compass-top".to_owned());
    move_drag(cx, top_cell.center());
    assert!(cx.debug_bounds("dock-landing-preview").is_some());
    drop_drag(cx, top_cell.center());

    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 4);
    assert_dock_invariants(&ws, cx);
    let leaves_4 = ws.update(cx, |ws, _| ws.dock().leaves());
    // Verify top-right is above bottom-right and all 4 folders are shown.
    let tr_b = bounds_of(cx, format!("dock-leaf-{}", leaves_4[2].0));
    let br_b = bounds_of(cx, format!("dock-leaf-{}", leaves_4[3].0));
    assert!(tr_b.bottom() <= br_b.top() + px(2.));
    assert_eq!(pane_folders(&ws, cx), [r"C:\d", r"C:\c", r"C:\a", r"C:\b"]);

    // 4) Also verify Left compass split: drag `C:\b` onto top-left leaf's Left compass cell.
    let b_tab_id = ws.update(cx, |ws, _| ws.dock().leaf_tabs(leaves_4[3]).unwrap()[0]);
    let tl_bounds = bounds_of(cx, format!("dock-leaf-{}", leaves_4[0].0));
    begin_drag(cx, format!("dock-tab-{b_tab_id}"));
    move_drag(cx, tl_bounds.center());
    let left_cell = bounds_of(cx, "dock-compass-left".to_owned());
    drop_drag(cx, left_cell.center());

    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 4);
    assert_dock_invariants(&ws, cx);
    let new_leaves = ws.update(cx, |ws, _| ws.dock().leaves());
    assert_eq!(pane_folders(&ws, cx)[0], r"C:\b");
    let leftmost = bounds_of(cx, format!("dock-leaf-{}", new_leaves[0].0));
    let next_right = bounds_of(cx, format!("dock-leaf-{}", new_leaves[1].0));
    assert!(leftmost.right() <= next_right.left() + px(2.));
}

/// Dragging a tab onto another pane's Center compass merges it into that pane's tab strip and
/// collapses the vacated pane; pressing Esc during a drag hides the overlay and preserves layout.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn center_merge_collapses_pane_and_esc_cancels_overlay(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (l1, l2, l3) = ws.update_in(cx, |ws, window, cx| {
        let l1 = ws.promote_to_dock(cx);
        let l2 = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("l2");
        let l3 = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\c")), window, cx)
            .expect("l3");
        (l1, l2, l3)
    });
    wait_active(&ws, cx, r"C:\c");

    // First verify Esc cancel: drag l3's tab over l1's center, press Esc -> overlay vanishes,
    // layout stays at 3 leaves.
    let tab_c = ws.update(cx, |ws, _| ws.dock().leaf_tabs(l3).unwrap()[0]);
    let b1 = bounds_of(cx, format!("dock-leaf-{}", l1.0));
    begin_drag(cx, format!("dock-tab-{tab_c}"));
    move_drag(cx, b1.center());
    assert!(cx.debug_bounds("dock-compass").is_some());
    assert!(cx.debug_bounds("dock-landing-preview").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    cx.simulate_mouse_up(b1.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(cx.debug_bounds("dock-compass").is_none());
    assert!(cx.debug_bounds("dock-landing-preview").is_none());
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 3);

    // Now drag l3's sole tab to l1's Center compass cell and drop -> merges into l1, collapses l3.
    begin_drag(cx, format!("dock-tab-{tab_c}"));
    move_drag(cx, b1.center());
    let center_cell = bounds_of(cx, "dock-compass-center".to_owned());
    drop_drag(cx, center_cell.center());

    assert!(cx.debug_bounds("dock-landing-preview").is_none());
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(l1).unwrap().len()),
        2
    );
    assert!(ws.update(cx, |ws, _| ws.dock().leaf(l3).is_none()));
    assert_eq!(pane_folders(&ws, cx), [r"C:\c", r"C:\b"]);
    assert_eq!(active_folder(&ws, cx), r"C:\c");
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaves()), vec![l1, l2]);
    assert_dock_invariants(&ws, cx);
}

/// Outer-edge docking wraps a 2-pane vertical split with a full-height right pane, and then wraps
/// the whole tree with a full-width bottom pane.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn outer_edge_docking_wraps_existing_tree_full_height_and_full_width(cx: &mut TestAppContext) {
    let dirs = [r"C:\top", r"C:\bot", r"C:\side", r"C:\foot"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);

    // Build vertical 2-pane split [top / bot] plus an extra tab `side` inside `top`.
    let (top_leaf, bot_leaf, side_tab) = ws.update_in(cx, |ws, window, cx| {
        let top_leaf = ws.promote_to_dock(cx);
        let bot_leaf = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\bot")), window, cx)
            .expect("bot");
        let side_tab = ws.new_tab_in_leaf(top_leaf, window, cx);
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\side"), NavKind::New, cx));
        (top_leaf, bot_leaf, side_tab)
    });
    wait_active(&ws, cx, r"C:\side");

    // Drag `side_tab` onto the outer-right paddle -> wraps [top / bot] on the full right edge.
    let top_b = bounds_of(cx, format!("dock-leaf-{}", top_leaf.0));
    begin_drag(cx, format!("dock-tab-{side_tab}"));
    move_drag(cx, top_b.center());
    let outer_right = bounds_of(cx, "dock-outer-right".to_owned());
    move_drag(cx, outer_right.center());
    let preview = bounds_of(cx, "dock-landing-preview".to_owned());
    let area = ws.update(cx, |ws, _| ws.dock_bounds().borrow().area().unwrap());
    assert!(
        preview.size.height > area.size.height - px(24.),
        "outer-right preview spans full height: {preview:?} vs {area:?}"
    );
    drop_drag(cx, outer_right.center());

    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 3);
    assert_dock_invariants(&ws, cx);
    let side_leaf = ws.update(cx, |ws, _| ws.dock().active_leaf);
    let top_after = bounds_of(cx, format!("dock-leaf-{}", top_leaf.0));
    let bot_after = bounds_of(cx, format!("dock-leaf-{}", bot_leaf.0));
    let side_after = bounds_of(cx, format!("dock-leaf-{}", side_leaf.0));
    assert!(
        side_after.size.height > top_after.size.height + px(50.)
            && side_after.size.height > bot_after.size.height + px(50.),
        "outer-right pane spans full height: {side_after:?}"
    );

    // Add `foot` to `side_leaf` and dock it onto outer-bottom -> full-width bottom pane.
    let foot_tab = ws.update_in(cx, |ws, window, cx| {
        let t = ws.new_tab_in_leaf(side_leaf, window, cx);
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\foot"), NavKind::New, cx));
        t
    });
    wait_active(&ws, cx, r"C:\foot");

    begin_drag(cx, format!("dock-tab-{foot_tab}"));
    move_drag(cx, side_after.center());
    let outer_bottom = bounds_of(cx, "dock-outer-bottom".to_owned());
    drop_drag(cx, outer_bottom.center());

    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 4);
    assert_dock_invariants(&ws, cx);
    let foot_leaf = ws.update(cx, |ws, _| ws.dock().active_leaf);
    let foot_after = bounds_of(cx, format!("dock-leaf-{}", foot_leaf.0));
    let top_final = bounds_of(cx, format!("dock-leaf-{}", top_leaf.0));
    assert!(
        foot_after.size.width > top_final.size.width + px(50.),
        "outer-bottom pane spans full width: {foot_after:?} vs {top_final:?}"
    );
}

/// Dragging within a docked pane's tab strip reorders its tabs cleanly, and dragging onto another
/// docked pane's tab strip moves the tab there (collapsing the source pane if vacated).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn dock_tab_strip_reorders_within_pane_and_moves_across_panes(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c", r"C:\d"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (left, right, tab_a, tab_b, tab_c, tab_d) = ws.update_in(cx, |ws, window, cx| {
        let left = ws.promote_to_dock(cx);
        let tab_a = ws.dock().leaf_tabs(left).unwrap()[0];
        let right = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\d")), window, cx)
            .expect("right");
        let tab_d = ws.dock().leaf_tabs(right).unwrap()[0];
        let tab_b = ws.new_tab_in_leaf(left, window, cx);
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\b"), NavKind::New, cx));
        let tab_c = ws.new_tab_in_leaf(left, window, cx);
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\c"), NavKind::New, cx));
        (left, right, tab_a, tab_b, tab_c, tab_d)
    });
    wait_active(&ws, cx, r"C:\c");
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![tab_a, tab_b, tab_c]
    );

    // 1) Reorder within left leaf's tab strip: drag tab_a past tab_c's right half.
    let c_bounds = bounds_of(cx, format!("dock-tab-{tab_c}"));
    begin_drag(cx, format!("dock-tab-{tab_a}"));
    let after_c = point(c_bounds.right() - px(4.), c_bounds.center().y);
    drop_drag(cx, after_c);

    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![tab_b, tab_c, tab_a]
    );
    assert_dock_invariants(&ws, cx);

    // 2) Move tab_a from left leaf onto right leaf's tab strip.
    let strip_r = bounds_of(cx, format!("dock-tab-strip-{}", right.0));
    begin_drag(cx, format!("dock-tab-{tab_a}"));
    let drop_r = point(strip_r.left() + px(120.), strip_r.center().y);
    move_drag(cx, drop_r);
    assert!(
        cx.debug_bounds("dock-landing-preview").is_none(),
        "hovering a docked tab strip must not show the dock overlay"
    );
    drop_drag(cx, drop_r);

    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![tab_b, tab_c]
    );
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(right).unwrap().to_vec()),
        vec![tab_d, tab_a]
    );
    assert_eq!(active_folder(&ws, cx), r"C:\a");
    assert_dock_invariants(&ws, cx);

    // 3) Drag both tabs out of right leaf onto left leaf's strip -> collapses right leaf to single-pane.
    let strip_l = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    begin_drag(cx, format!("dock-tab-{tab_a}"));
    drop_drag(cx, point(strip_l.right() - px(32.), strip_l.center().y));
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);

    let strip_l = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    begin_drag(cx, format!("dock-tab-{tab_d}"));
    drop_drag(cx, point(strip_l.right() - px(32.), strip_l.center().y));
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_count()),
        1,
        "moving the last tab out of the second pane collapses back to 1 leaf"
    );
    assert_eq!(active_folder(&ws, cx), r"C:\d");
}

/// Tearing off a tab from a docked pane outside the window opens a new window and cleanly
/// collapses the vacated source pane (and returns to single-pane when only 1 leaf remains).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn tear_off_from_docked_pane_opens_new_window_and_collapses_leaf(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);

    let (_l1, l2, l3) = ws.update_in(cx, |ws, window, cx| {
        let l1 = ws.promote_to_dock(cx);
        let l2 = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("l2");
        let l3 = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\c")), window, cx)
            .expect("l3");
        (l1, l2, l3)
    });
    wait_active(&ws, cx, r"C:\c");

    // Drag l3's sole tab outside the window -> TabGhost shows, dock overlay hides.
    let tab_c = ws.update(cx, |ws, _| ws.dock().leaf_tabs(l3).unwrap()[0]);
    begin_drag(cx, format!("dock-tab-{tab_c}"));
    let outside = point(px(-40.), px(300.));
    move_drag(cx, outside);
    assert!(
        ws.update(cx, |ws, _| ws.tab_ghost_shown_for_test())
            .is_some(),
        "TabGhost should show outside window"
    );
    assert!(cx.debug_bounds("dock-landing-preview").is_none());
    assert!(cx.debug_bounds("dock-compass").is_none());
    drop_drag(cx, outside);

    let windows = workspaces_open(cx);
    assert_eq!(windows.len(), 2, "torn-off tab opened a new window");
    let torn_path = cx.update(|_, cx| {
        windows[1]
            .read(cx)
            .unwrap()
            .active_view()
            .read(cx)
            .display_path()
            .map(Path::to_path_buf)
    });
    assert_eq!(torn_path, Some(p(r"C:\c")));
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\b"]);
    assert_dock_invariants(&ws, cx);

    // Tear off l2's sole tab -> 3rd window opens and source collapses cleanly to single-pane mode.
    let tab_b = ws.update(cx, |ws, _| ws.dock().leaf_tabs(l2).unwrap()[0]);
    begin_drag(cx, format!("dock-tab-{tab_b}"));
    drop_drag(cx, outside);

    assert_eq!(workspaces_open(cx).len(), 3);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_count()),
        1,
        "source window collapses back to 1 leaf"
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\a"]);
}

/// Stress test: repeated drag -> split -> merge -> rearrange -> Esc cancel -> close ->
/// Ctrl+Shift+T reopen across 5 tabs/panes preserves all DockTree invariants with zero leaks.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end stress test across drag, split, merge, cancel, close, and reopen"
)]
fn stress_drag_split_merge_rearrange_close_reopen(cx: &mut TestAppContext) {
    let dirs = [r"C:\f1", r"C:\f2", r"C:\f3", r"C:\f4", r"C:\f5"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Horizontal,
                cx,
            );
        });
    });
    settle(cx);
    open_more_tabs(&ws, cx, &dirs[1..]);

    // Round 1: split right from single pane.
    let area = ws.update(cx, |ws, _| ws.dock_bounds().borrow().area().unwrap());
    let tab1_id = ws.read_with(cx, |ws, _| ws.dock().all_tab_ids()[1]);
    begin_drag(cx, format!("dock-tab-{tab1_id}"));
    drop_drag(cx, point(area.right() - px(40.), area.center().y));
    assert_dock_invariants(&ws, cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);

    // Round 2: split left leaf vertically, then outer-bottom, then split right horizontally -> 5 panes.
    for (zone_sel, outer) in [
        ("dock-compass-bottom", false),
        ("dock-outer-bottom", true),
        ("dock-compass-left", false),
    ] {
        let (src_tab, target_leaf) = ws.update(cx, |ws, _| {
            let dock = ws.dock();
            let leaves = dock.leaves();
            let multi = leaves
                .iter()
                .copied()
                .find(|&l| dock.leaf_tabs(l).unwrap().len() >= 2)
                .expect("leaf with >= 2 tabs");
            let tab = dock.leaf_tabs(multi).unwrap()[0];
            let target = leaves
                .iter()
                .copied()
                .find(|&l| l != multi)
                .unwrap_or(multi);
            (tab, target)
        });
        let target_b = bounds_of(cx, format!("dock-leaf-{}", target_leaf.0));
        begin_drag(cx, format!("dock-tab-{src_tab}"));
        move_drag(cx, target_b.center());
        let drop_pt = bounds_of(cx, zone_sel.to_owned()).center();
        drop_drag(cx, drop_pt);
        let _ = outer;
        assert_dock_invariants(&ws, cx);
    }
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 5);

    // Round 3: center-merge two leaves back into leaf 0, then Esc-cancel a drag.
    for _ in 0..2 {
        let (src_tab, dst_leaf) = ws.update(cx, |ws, _| {
            let dock = ws.dock();
            let leaves = dock.leaves();
            let dst = leaves[0];
            let src = *leaves.last().unwrap();
            (dock.leaf_tabs(src).unwrap()[0], dst)
        });
        let dst_b = bounds_of(cx, format!("dock-leaf-{}", dst_leaf.0));
        begin_drag(cx, format!("dock-tab-{src_tab}"));
        move_drag(cx, dst_b.center());
        let center = bounds_of(cx, "dock-compass-center".to_owned()).center();
        drop_drag(cx, center);
        assert_dock_invariants(&ws, cx);
    }
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 3);

    // Reorder inside leaf 0's tab strip (now holds 3 tabs).
    let (l0, first_tab, last_tab) = ws.update(cx, |ws, _| {
        let dock = ws.dock();
        let l0 = dock.leaves()[0];
        let tabs = dock.leaf_tabs(l0).unwrap();
        (l0, tabs[0], *tabs.last().unwrap())
    });
    let last_b = bounds_of(cx, format!("dock-tab-{last_tab}"));
    begin_drag(cx, format!("dock-tab-{first_tab}"));
    drop_drag(cx, point(last_b.right() - px(4.), last_b.center().y));
    assert_dock_invariants(&ws, cx);
    assert_eq!(
        ws.update(cx, |ws, _| *ws
            .dock()
            .leaf_tabs(l0)
            .unwrap()
            .last()
            .unwrap()),
        first_tab
    );

    // Close 4 of 5 tabs via Ctrl+W -> collapses back to single-pane with 1 tab.
    for _ in 0..4 {
        cx.simulate_keystrokes("ctrl-w");
        settle(cx);
        assert_dock_invariants(&ws, cx);
    }
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 1);
    assert_eq!(ws.update(cx, |ws, _| ws.tab_views().count()), 1);

    // Reopen 2 closed tabs via ReopenClosedTab and dock again cleanly!
    for _ in 0..2 {
        cx.dispatch_action(crate::workspace::ReopenClosedTab);
        settle(cx);
    }
    assert_eq!(ws.update(cx, |ws, _| ws.tab_views().count()), 3);

    let area = ws.update(cx, |ws, _| ws.dock_bounds().borrow().area().unwrap());
    let drag_tab_id = ws.update(cx, |ws, _| {
        let leaf = ws.dock().active_leaf;
        ws.dock().leaf_tabs(leaf).unwrap()[2]
    });
    begin_drag(cx, format!("dock-tab-{drag_tab_id}"));
    drop_drag(cx, point(area.center().x, area.bottom() - px(40.)));
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_dock_invariants(&ws, cx);
}

/// Tab menu actions (`TabToOtherSide`, `CopyTabToOtherSide`) and promotion from legacy horizontal
/// 2-sides mode route cleanly to `DockTree` operations with zero split tabs or simultaneous sides.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn tab_menu_actions_and_legacy_sides_promotion_in_dock_mode(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\d"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);

    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Horizontal,
                cx,
            );
        });
    });
    settle(cx);
    ws.update_in(cx, |ws, window, cx| {
        ws.split(0, p(r"C:\b"), window, cx);
    });
    wait_active(&ws, cx, r"C:\b");
    ws.update_in(cx, |ws, _, cx| {
        ws.promote_to_dock(cx);
    });
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\b"]);
    assert_dock_invariants(&ws, cx);

    let (left, right, tab_a) = ws.update(cx, |ws, _| {
        let dock = ws.dock();
        let leaves = dock.leaves();
        (leaves[0], leaves[1], dock.leaf_tabs(leaves[0]).unwrap()[0])
    });
    let copy_label = t!("sidebar.tab_copy_side").into_owned();
    let move_label = t!("sidebar.tab_side").into_owned();
    side_menus::right_click(cx, &format!("dock-tab-{tab_a}"));
    let labels = side_menus::labels(cx).expect("docked tab context menu should open");
    assert!(labels.contains(&copy_label), "{labels:?}");
    assert!(labels.contains(&move_label), "{labels:?}");
    side_menus::pick(cx, &copy_label);
    settle(cx);

    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(right).unwrap().len()),
        2
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\a"]);
    assert_dock_invariants(&ws, cx);

    let tab_d = ws.update_in(cx, |ws, window, cx| {
        ws.open_folder_in_dock_leaf(left, p(r"C:\d"), window, cx)
    });
    wait_active(&ws, cx, r"C:\d");
    side_menus::right_click(cx, &format!("dock-tab-{tab_d}"));
    side_menus::pick(cx, &move_label);
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().len()),
        1
    );
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(right).unwrap().len()),
        3
    );
    assert_eq!(active_folder(&ws, cx), r"C:\d");
    assert_dock_invariants(&ws, cx);
}

/// Bulk close actions (`close_tabs_after`, `close_duplicate_tabs`) scope to the active leaf and
/// protect pinned/visible tabs, while pinned docked tabs still render a clickable close button and
/// close cleanly on middle-click.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn dock_pinned_tab_protection_and_scoped_close_actions(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);
    let (left, right, tab_a, tab_b) = ws.update_in(cx, |ws, window, cx| {
        let left = ws.promote_to_dock(cx);
        let right = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("right");
        let dock = ws.dock();
        let tab_a = dock.leaf_tabs(left).unwrap()[0];
        let tab_b = dock.leaf_tabs(right).unwrap()[0];
        (left, right, tab_a, tab_b)
    });
    wait_active(&ws, cx, r"C:\b");

    ws.update_in(cx, |ws, window, cx| {
        ws.open_folder_in_dock_leaf(right, p(r"C:\a"), window, cx);
    });
    wait_active(&ws, cx, r"C:\a");
    ws.update_in(cx, |ws, window, cx| {
        ws.close_duplicate_tabs(window, cx);
    });
    settle(cx);
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\a"]);

    ws.update_in(cx, |ws, window, cx| {
        ws.open_folder_in_dock_leaf(right, p(r"C:\c"), window, cx);
    });
    wait_active(&ws, cx, r"C:\c");
    let tab_b_ix = ws.update(cx, |ws, cx| {
        ws.tab_views()
            .enumerate()
            .find(|(_, v)| {
                v.read(cx)
                    .display_path()
                    .is_some_and(|path| path == Path::new(r"C:\b"))
            })
            .unwrap()
            .0
    });
    ws.update_in(cx, |ws, window, cx| {
        ws.close_tabs_after(tab_b_ix, window, cx);
    });
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(right).unwrap().to_vec()),
        vec![tab_b]
    );
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![tab_a]
    );

    ws.update(cx, |ws, cx| ws.toggle_pin(0, cx));
    settle(cx);
    assert!(
        cx.debug_bounds(leak_selector(format!("dock-tab-pin-{tab_a}")))
            .is_some(),
        "pinned docked tab shows a pin indicator"
    );
    assert!(
        cx.debug_bounds(leak_selector(format!("dock-tab-close-{tab_a}")))
            .is_some(),
        "pinned docked tab still keeps a visible close button"
    );
    let pinned_bounds = bounds_of(cx, format!("dock-tab-{tab_a}"));
    cx.simulate_mouse_down(
        pinned_bounds.center(),
        MouseButton::Middle,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        pinned_bounds.center(),
        MouseButton::Middle,
        Modifiers::none(),
    );
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_count()),
        1,
        "middle-clicking the pinned tab in a 2-leaf dock closes it and collapses to 1 leaf"
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\b"]);
}

/// Restoring a legacy 2-pane `SessionTab` promotes it directly into two single-pane tabs in a
/// 2-leaf `DockTree` while preserving active pane selection, split ratio, and synced flag.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn restore_legacy_split_session_tab_promotes_into_two_leaves(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);
    let legacy = crate::settings::Session {
        active: 0,
        tabs: vec![SessionTab {
            panes: vec![p(r"C:\a"), p(r"C:\b")],
            active_pane: 1,
            ratio: 0.4,
            pinned: false,
            name: None,
            synced: true,
            home: false,
            page: None,
            expanded: Vec::new(),
            searches: Vec::new(),
            other: serde_json::Map::new(),
        }],
        workspace: None,
        split: None,
        dock: None,
        other: serde_json::Map::new(),
    };
    ws.update_in(cx, |ws, window, cx| {
        ws.restore_session(&legacy, window, cx);
    });
    wait_active(&ws, cx, r"C:\b");
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.tab_views().count()), 2);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\b"]);
    assert_eq!(active_folder(&ws, cx), r"C:\b");
    assert_dock_invariants(&ws, cx);
}

/// Opening Settings while docked in horizontal-tabs-own-row mode keeps the dock layout and every
/// pane's tab strip rendered so the user can always click another pane's tab directly.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn settings_page_keeps_clickable_tab_strip_in_dock_mode(cx: &mut TestAppContext) {
    let dirs = [r"C:\a", r"C:\b"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                },
                cx,
            );
        });
    });
    settle(cx);

    // Split into 2 docked panes -> per-pane tab strips are shown.
    let (left, right, tab_a) = ws.update_in(cx, |ws, window, cx| {
        let left = ws.promote_to_dock(cx);
        let right = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("split right");
        let tab_a = ws.dock().leaf_tabs(left).unwrap()[0];
        (left, right, tab_a)
    });
    wait_active(&ws, cx, r"C:\b");
    assert!(cx.debug_bounds("dock-area").is_some());
    let _ = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    let _ = bounds_of(cx, format!("dock-tab-strip-{}", right.0));

    // Open Settings (Ctrl+,) -> Settings opens inside the right docked pane, keeping dock-area
    // and both per-pane tab strips rendered and clickable.
    cx.simulate_keystrokes("ctrl-,");
    settle(cx);
    assert!(cx.debug_bounds("dock-area").is_some());
    let _ = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    let _ = bounds_of(cx, format!("dock-tab-strip-{}", right.0));

    // Click tab_a on the left pane's strip -> activates the left pane directly!
    let tab0 = bounds_of(cx, format!("dock-tab-{tab_a}"));
    cx.simulate_mouse_down(tab0.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(tab0.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(cx.debug_bounds("dock-area").is_some());
    assert_eq!(active_folder(&ws, cx), r"C:\a");
    assert_dock_invariants(&ws, cx);
}

/// Regression: switching from a docked window to a saved workspace containing a 2-pane split
/// `SessionTab` with `active_pane = 1` restores both folders cleanly without panicking, and
/// `close_other_tabs` in dock mode scopes strictly to the clicked tab's docked leaf.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn switch_from_docked_window_to_saved_split_workspace_and_close_other_tabs(
    cx: &mut TestAppContext,
) {
    let dirs = [r"C:\a", r"C:\b", r"C:\c", r"C:\x", r"C:\y"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);
    let (left, right, tab_a) = ws.update_in(cx, |ws, window, cx| {
        let left = ws.promote_to_dock(cx);
        let right = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\b")), window, cx)
            .expect("right");
        ws.open_folder_in_dock_leaf(right, p(r"C:\c"), window, cx);
        let tab_a = ws.dock().leaf_tabs(left).unwrap()[0];
        (left, right, tab_a)
    });
    wait_active(&ws, cx, r"C:\c");
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(right).unwrap().len()),
        2
    );

    // `close_other_tabs` on `C:\c` (right leaf) closes `C:\b` in right leaf without touching left leaf!
    let c_ix = ws.update(cx, |ws, _| ws.active);
    ws.update_in(cx, |ws, window, cx| {
        ws.close_other_tabs(c_ix, window, cx);
    });
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![tab_a]
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\a", r"C:\c"]);
    assert_dock_invariants(&ws, cx);

    // Now switch from the docked window to a saved workspace holding a 2-pane split tab with
    // `active_pane = 1` (vertical-tabs style): must not panic and must restore both folders with
    // the right pane (`C:\y`) active!
    let split_tab = SessionTab {
        panes: vec![p(r"C:\x"), p(r"C:\y")],
        active_pane: 1,
        ratio: 0.5,
        pinned: false,
        name: None,
        synced: false,
        home: false,
        page: None,
        expanded: Vec::new(),
        searches: Vec::new(),
        other: serde_json::Map::new(),
    };
    cx.update(|_, cx| {
        crate::saved_workspaces::WorkspaceStore::global(cx).update(cx, |store, cx| {
            store.update(
                |w| {
                    let _ = w.save("LegacySplit", vec![split_tab], 0);
                },
                cx,
            );
        });
    });
    ws.update_in(cx, |ws, window, cx| {
        ws.open_saved_workspace("LegacySplit", window, cx);
    });
    wait_active(&ws, cx, r"C:\y");
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(pane_folders(&ws, cx), [r"C:\x", r"C:\y"]);
    assert_eq!(active_folder(&ws, cx), r"C:\y");
}

/// `Ctrl+Shift+T` (`NewPaneBeside`) duplicates the active pane's current folder into a new tab
/// docked to the right (`DockZone::Right`), both from 1-pane mode and from an already-split
/// leaf, focuses the new pane, and is a no-op on full-window pages like Settings.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn ctrl_shift_t_creates_docked_pane_to_the_right(cx: &mut TestAppContext) {
    let dirs = [r"C:\alpha", r"C:\beta"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 1);

    // 1. From 1-pane mode: splits into 2 horizontal leaves, both on C:\alpha,
    //    and focuses the new right leaf.
    cx.simulate_keystrokes("ctrl-shift-t");
    wait_active(&ws, cx, r"C:\alpha");
    let (left, right) = ws.update(cx, |ws, _| {
        let dock = ws.dock();
        assert_eq!(dock.leaf_count(), 2);
        let leaves = dock.leaves();
        assert_eq!(dock.active_leaf, leaves[1], "new right leaf must be active");
        (leaves[0], leaves[1])
    });
    assert_eq!(pane_folders(&ws, cx), [r"C:\alpha", r"C:\alpha"]);
    let left_b = bounds_of(cx, format!("dock-leaf-{}", left.0));
    let right_b = bounds_of(cx, format!("dock-leaf-{}", right.0));
    assert!(
        left_b.right() <= right_b.left() + px(2.),
        "new pane must be to the right of active pane: {left_b:?} {right_b:?}"
    );
    assert_dock_invariants(&ws, cx);

    // Navigate the right pane to C:\beta, then press Alt+Shift+N again from that docked leaf.
    ws.update_in(cx, |ws, _, cx| {
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\beta"), NavKind::New, cx));
    });
    wait_active(&ws, cx, r"C:\beta");

    // 2. From an already-docked leaf: splits that leaf horizontally to the right duplicating C:\beta.
    cx.simulate_keystrokes("ctrl-shift-t");
    wait_active(&ws, cx, r"C:\beta");
    let third = ws.update(cx, |ws, _| {
        let dock = ws.dock();
        assert_eq!(dock.leaf_count(), 3);
        let leaves = dock.leaves();
        assert_eq!(leaves[0], left);
        assert_eq!(leaves[1], right);
        assert_eq!(dock.active_leaf, leaves[2]);
        leaves[2]
    });
    assert_eq!(pane_folders(&ws, cx), [r"C:\alpha", r"C:\beta", r"C:\beta"]);
    let right_b = bounds_of(cx, format!("dock-leaf-{}", right.0));
    let third_b = bounds_of(cx, format!("dock-leaf-{}", third.0));
    assert!(
        right_b.right() <= third_b.left() + px(2.),
        "third pane must sit to the right of the split leaf: {right_b:?} {third_b:?}"
    );
    assert_dock_invariants(&ws, cx);

    // 3. Docked Settings pane: Ctrl+Shift+T splits a new pane to the right while keeping Settings
    //    docked in its leaf.
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let leaves_before = ws.update(cx, |ws, _| ws.dock().leaf_count());
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_count()),
        leaves_before + 1
    );
    // Close the newly split pane and Settings to return to the 3 docked panes.
    cx.dispatch_action(crate::workspace::CloseTab);
    settle(cx);
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(third, window, cx);
    });
    settle(cx);
    cx.dispatch_action(crate::workspace::CloseTab);
    settle(cx);

    // 4. Pinned tab: Alt+Shift+N splits a new unpinned pane to the right while the pinned tab
    //    stays pinned.
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(left, window, cx);
        let active_ix = ws.active;
        ws.toggle_pin(active_ix, cx);
    });
    settle(cx);
    let leaves_before_pin = ws.update(cx, |ws, _| ws.dock().leaf_count());
    cx.simulate_keystrokes("ctrl-shift-t");
    wait_active(&ws, cx, r"C:\alpha");
    ws.read_with(cx, |ws, cx| {
        assert_eq!(ws.dock().leaf_count(), leaves_before_pin + 1);
        let pinned = pinned_tabs(ws, cx);
        assert!(pinned[0], "original pinned tab stays pinned: {pinned:?}");
        assert!(
            !pinned[ws.active],
            "new split tab is not pinned: {pinned:?}"
        );
    });
    assert_dock_invariants(&ws, cx);

    // 5. Home tab: Alt+Shift+N opens a new docked pane to the right and dims the unfocused Home
    //    pane on the left.
    let leaves_before_home = ws.update(cx, |ws, _| ws.dock().leaf_count());
    cx.dispatch_action(crate::workspace::GoHome);
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.dock().leaf_count(), leaves_before_home + 1);
    });
    assert!(
        cx.debug_bounds("unfocused-pane").is_some(),
        "unfocused docked Home pane is dimmed"
    );
    assert_dock_invariants(&ws, cx);
}

/// `Ctrl+Alt+T` (`NewPaneBelow`) duplicates the active pane's current folder into a new tab
/// docked below (`DockZone::Bottom`), both from 1-pane mode and from an already-split leaf,
/// focuses the new pane, and is a no-op on full-window pages like Settings.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn ctrl_alt_t_creates_docked_pane_below(cx: &mut TestAppContext) {
    let dirs = [r"C:\alpha", r"C:\beta"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().leaf_count()), 1);

    // 1. From 1-pane mode: splits vertically into top and bottom leaves, both on C:\alpha,
    //    and focuses the new bottom leaf.
    cx.simulate_keystrokes("ctrl-alt-t");
    wait_active(&ws, cx, r"C:\alpha");
    let (top, bottom) = ws.update(cx, |ws, _| {
        let dock = ws.dock();
        assert_eq!(dock.leaf_count(), 2);
        let leaves = dock.leaves();
        assert_eq!(
            dock.active_leaf, leaves[1],
            "new bottom leaf must be active"
        );
        (leaves[0], leaves[1])
    });
    assert_eq!(pane_folders(&ws, cx), [r"C:\alpha", r"C:\alpha"]);
    let top_b = bounds_of(cx, format!("dock-leaf-{}", top.0));
    let bottom_b = bounds_of(cx, format!("dock-leaf-{}", bottom.0));
    assert!(
        top_b.bottom() <= bottom_b.top() + px(2.),
        "new pane must be below active pane: {top_b:?} {bottom_b:?}"
    );
    assert_dock_invariants(&ws, cx);

    // 2. Navigate bottom pane to C:\beta, then split below again.
    ws.update_in(cx, |ws, _, cx| {
        ws.active_view()
            .update(cx, |e, cx| e.navigate(p(r"C:\beta"), NavKind::New, cx));
    });
    wait_active(&ws, cx, r"C:\beta");
    cx.simulate_keystrokes("ctrl-alt-t");
    wait_active(&ws, cx, r"C:\beta");
    let third = ws.update(cx, |ws, _| {
        let dock = ws.dock();
        assert_eq!(dock.leaf_count(), 3);
        let leaves = dock.leaves();
        assert_eq!(dock.active_leaf, leaves[2]);
        leaves[2]
    });
    assert_eq!(pane_folders(&ws, cx), [r"C:\alpha", r"C:\beta", r"C:\beta"]);
    let bottom_b = bounds_of(cx, format!("dock-leaf-{}", bottom.0));
    let third_b = bounds_of(cx, format!("dock-leaf-{}", third.0));
    assert!(
        bottom_b.bottom() <= third_b.top() + px(2.),
        "third pane must sit below second leaf: {bottom_b:?} {third_b:?}"
    );
    assert_dock_invariants(&ws, cx);

    // 3. Docked Settings pane: Ctrl+Alt+T splits a new pane below while keeping multi-pane mode.
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let leaves_before = ws.update(cx, |ws, _| ws.dock().leaf_count());
    cx.simulate_keystrokes("ctrl-alt-t");
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.dock().leaf_count()),
        leaves_before + 1
    );
}

fn assert_dock_dimming_and_footer(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    expected_leaf: crate::workspace::dock::DockLeafId,
    expected_dim: f32,
) {
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().active_leaf),
        expected_leaf
    );
    assert!(cx.debug_bounds("active-pane-outline").is_none());
    assert!(cx.debug_bounds("active-pane-tint").is_none());
    let views = ws.read_with(cx, |ws, _| ws.pane_views());
    let active_view = ws.read_with(cx, |ws, _| ws.active_view().clone());
    for v in &views {
        let op = v.read_with(cx, Explorer::pane_opacity);
        if v == &active_view {
            assert!(
                (op - 1.0).abs() < 1e-5,
                "active pane opacity must be 1.0, got {op}"
            );
        } else {
            assert!(
                (op - expected_dim).abs() < 1e-5,
                "unfocused pane opacity must be {expected_dim}, got {op}"
            );
        }
    }
    let status = bounds_of(cx, "status-row".to_owned());
    let leaf_b = bounds_of(cx, format!("dock-leaf-{}", expected_leaf.0));
    assert!(
        status.left() >= leaf_b.left() - px(2.)
            && status.right() <= leaf_b.right() + px(2.)
            && status.bottom() <= leaf_b.bottom() + px(2.),
        "status-row {status:?} must lie inside active leaf {leaf_b:?}"
    );
    assert_eq!(
        super::status_chip::status_rows(cx).len(),
        1,
        "exactly one status row (active pane only)"
    );
}

/// GlazeWM spatial navigation (`Alt+Left`, `Alt+Right`, `Alt+Up`, `Alt+Down`) in a 3-pane L-shape
/// and a 2x2 docked grid, deeper key-context precedence (`PathBar`, `FilterBar`), active-only
/// footer movement, unfocused pane dimming, and click-to-activate.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn alt_arrows_navigate_spatially_with_dimming_and_active_only_footer(cx: &mut TestAppContext) {
    let dirs = [r"C:\tl", r"C:\tr", r"C:\bl", r"C:\br"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 900.);

    // Build 3-pane L-shape: TL (C:\tl), BL (C:\bl), Right (C:\tr).
    let (tl, tr) = ws.update_in(cx, |ws, window, cx| {
        let tl = ws.promote_to_dock(cx);
        let tr = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\tr")), window, cx)
            .expect("split right");
        (tl, tr)
    });
    wait_active(&ws, cx, r"C:\tr");
    let bl = ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(tl, window, cx);
        ws.split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\bl")), window, cx)
            .expect("split bottom")
    });
    wait_active(&ws, cx, r"C:\bl");

    let active_leaf = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.dock().active_leaf);

    // Start at BL -> Alt+Up goes to TL; Alt+Up again at top edge is a no-op.
    assert_dock_dimming_and_footer(&ws, cx, bl, 0.35);
    cx.simulate_keystrokes("alt-up");
    settle(cx);
    assert_dock_dimming_and_footer(&ws, cx, tl, 0.35);
    cx.simulate_keystrokes("alt-up");
    settle(cx);
    assert_eq!(active_leaf(cx), tl);

    // L-shape transitions: TL -> Right -> TL -> BL -> Right.
    for (keys, expected) in [
        ("alt-right", tr),
        ("alt-left", tl),
        ("alt-down", bl),
        ("alt-right", tr),
    ] {
        cx.simulate_keystrokes(keys);
        settle(cx);
        assert_dock_dimming_and_footer(&ws, cx, expected, 0.35);
    }

    // Split Right vertically to form a 2x2 grid: [tl, tr / bl, br].
    let br = ws.update_in(cx, |ws, window, cx| {
        ws.split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\br")), window, cx)
            .expect("split br")
    });
    wait_active(&ws, cx, r"C:\br");

    // Walk full 2x2 loop: BR -> TR -> TL -> BL -> BR, then verify bottom-right edge no-ops.
    assert_dock_dimming_and_footer(&ws, cx, br, 0.35);
    for (keys, expected) in [
        ("alt-up", tr),
        ("alt-left", tl),
        ("alt-down", bl),
        ("alt-right", br),
    ] {
        cx.simulate_keystrokes(keys);
        settle(cx);
        assert_dock_dimming_and_footer(&ws, cx, expected, 0.35);
    }
    cx.simulate_keystrokes("alt-right");
    cx.simulate_keystrokes("alt-down");
    settle(cx);
    assert_eq!(active_leaf(cx), br);

    // Custom `unfocused_pane_opacity` (60%) applies to all 3 unfocused panes immediately.
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.unfocused_pane_opacity = 60, cx);
        });
    });
    settle(cx);
    assert_dock_dimming_and_footer(&ws, cx, br, 0.60);

    // Clicking anywhere in an unfocused dimmed docked pane (TL) immediately activates it.
    let tl_bounds = bounds_of(cx, format!("dock-leaf-{}", tl.0));
    cx.simulate_mouse_down(tl_bounds.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(tl_bounds.center(), MouseButton::Left, Modifiers::none());
    settle(cx);
    assert_dock_dimming_and_footer(&ws, cx, tl, 0.60);

    // Deeper key contexts (`PathBar` and `FilterBar`) take precedence for `alt-down` over
    // `Workspace::FocusPaneDown` (does NOT jump from TL down to BL).
    cx.simulate_keystrokes("ctrl-l");
    settle(cx);
    cx.simulate_keystrokes("alt-down");
    settle(cx);
    assert_eq!(
        active_leaf(cx),
        tl,
        "PathBar alt-down must not switch panes"
    );
    cx.simulate_keystrokes("escape escape");
    settle(cx);

    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_keystrokes("alt-down");
    settle(cx);
    assert_eq!(
        active_leaf(cx),
        tl,
        "FilterBar alt-down must not switch panes"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
}

/// Legacy 2-pane split (`dock.is_none()`): `Alt+Left` and `Alt+Right` switch cleanly between pane
/// 0 and pane 1, while `Alt+Up` and `Alt+Down` are safe no-ops.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn alt_left_right_switches_legacy_two_pane_split(cx: &mut TestAppContext) {
    let dirs = [r"C:\left", r"C:\right"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);
    ws.update_in(cx, |ws, window, cx| {
        ws.split(0, p(r"C:\right"), window, cx);
    });
    wait_active(&ws, cx, r"C:\right");
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(ws.read_with(cx, |ws, _| ws.active_pane()), 1);

    // Up/Down are no-ops in a horizontal 2-pane split.
    cx.simulate_keystrokes("alt-up");
    cx.simulate_keystrokes("alt-down");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.active_pane()), 1);

    // Alt+Left moves to pane 0; Alt+Left again is a no-op; Alt+Right moves back to pane 1.
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.active_pane()), 0);
    assert_eq!(active_folder(&ws, cx), r"C:\left");

    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.active_pane()), 0);

    cx.simulate_keystrokes("alt-right");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.active_pane()), 1);
    assert_eq!(active_folder(&ws, cx), r"C:\right");
}

fn assert_dock_top_margin_and_tab_dimensions(cx: &mut TestAppContext, compact_chrome: bool) {
    let dirs = [r"C:\alpha", r"C:\beta", r"C:\gamma"];
    let (ws, cx) = dock_window(cx, &dirs, 1400., 800.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.compact_chrome = compact_chrome;
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                },
                cx,
            );
        });
    });
    settle(cx);

    // Measure single-pane tab and paper geometry before splitting.
    let single_tab_id = ws.read_with(cx, |ws, _| {
        let dock = ws.dock();
        dock.leaf_tabs(dock.active_leaf).unwrap()[0]
    });
    let single_tab = bounds_of(cx, format!("dock-tab-{single_tab_id}"));
    let single_paper = bounds_of(cx, "paper".to_owned());
    assert!(
        single_tab.top() > px(0.),
        "single-pane horizontal tab has positive top margin (compact={compact_chrome}): {single_tab:?}"
    );

    // Split horizontally via Alt+Shift+N into 2 docked panes.
    cx.simulate_keystrokes("ctrl-shift-t");
    wait_active(&ws, cx, r"C:\alpha");
    let (left, right, left_tab_id, right_tab_id) = ws.read_with(cx, |ws, _| {
        let dock = ws.dock();
        let leaves = dock.leaves();
        let l = leaves[0];
        let r = leaves[1];
        (
            l,
            r,
            dock.leaf_tabs(l).unwrap()[0],
            dock.leaf_tabs(r).unwrap()[0],
        )
    });

    let strip_l = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    let strip_r = bounds_of(cx, format!("dock-tab-strip-{}", right.0));
    let tab_l = bounds_of(cx, format!("dock-tab-{left_tab_id}"));
    let tab_r = bounds_of(cx, format!("dock-tab-{right_tab_id}"));
    let dock_paper = bounds_of(cx, "paper".to_owned());

    // Top-most docked tab strips never collide with y = 0 and align with single-pane tabs.
    assert!(
        strip_l.top() > px(0.) && strip_r.top() > px(0.),
        "top-most docked strips must have positive top margin (compact={compact_chrome}): left={strip_l:?}, right={strip_r:?}"
    );
    assert!(
        (strip_l.top() - single_tab.top()).abs() <= px(1.),
        "top-most docked strip top ({:?}) matches single-pane tab top ({:?}) (compact={compact_chrome})",
        strip_l.top(),
        single_tab.top()
    );
    assert!(
        (tab_l.top() - single_tab.top()).abs() <= px(1.)
            && (tab_r.top() - single_tab.top()).abs() <= px(1.),
        "docked tab tops ({:?}, {:?}) match single-pane tab top ({:?}) (compact={compact_chrome})",
        tab_l.top(),
        tab_r.top(),
        single_tab.top()
    );
    assert!(
        (tab_l.size.height - single_tab.size.height).abs() <= px(1.)
            && (tab_r.size.height - single_tab.size.height).abs() <= px(1.),
        "docked tab heights ({:?}, {:?}) match single-pane tab height ({:?}) (compact={compact_chrome})",
        tab_l.size.height,
        tab_r.size.height,
        single_tab.size.height
    );
    assert!(
        (strip_l.size.height - single_tab.size.height).abs() <= px(1.),
        "docked strip height ({:?}) matches unified tab row height ({:?}) (compact={compact_chrome})",
        strip_l.size.height,
        single_tab.size.height
    );
    assert!(
        (tab_l.size.width - single_tab.size.width).abs() <= px(1.),
        "docked tab width ({:?}) matches single-pane tab width ({:?}) when room permits (compact={compact_chrome})",
        tab_l.size.width,
        single_tab.size.width
    );
    assert!(
        (dock_paper.top() - single_paper.top()).abs() <= px(1.),
        "top-most docked paper top ({:?}) matches single-pane paper top ({:?}) (compact={compact_chrome})",
        dock_paper.top(),
        single_paper.top()
    );

    // Add a vertical split and confirm bottom strip shares the same unified height.
    let bottom = ws.update_in(cx, |ws, window, cx| {
        ws.split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\gamma")), window, cx)
            .expect("split vertical")
    });
    wait_active(&ws, cx, r"C:\gamma");
    let strip_b = bounds_of(cx, format!("dock-tab-strip-{}", bottom.0));
    assert!(
        (strip_b.size.height - strip_l.size.height).abs() <= px(1.),
        "vertical split strip height ({:?}) matches top strip height ({:?}) (compact={compact_chrome})",
        strip_b.size.height,
        strip_l.size.height
    );
}

/// Top-most docked tab strips keep positive top margin matching single-pane horizontal tabs, and
/// tab item height, top alignment, width, and paper top stay consistent across single-pane <->
/// split/docked transitions under compact chrome.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn dock_top_margin_and_tab_dimensions_match_single_pane(cx: &mut TestAppContext) {
    assert_dock_top_margin_and_tab_dimensions(cx, true);
}

/// Same top-margin and tab-dimension consistency check under conventional chrome
/// (`compact_chrome = false`).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn dock_top_margin_and_tab_dimensions_match_single_pane_conventional_chrome(
    cx: &mut TestAppContext,
) {
    assert_dock_top_margin_and_tab_dimensions(cx, false);
}

fn assert_hover_tooltip(cx: &mut VisualTestContext, selector: String, expected: &str) {
    let tab_b = bounds_of(cx, selector);
    cx.simulate_mouse_move(
        point(tab_b.left() + px(24.), tab_b.center().y),
        None,
        Modifiers::none(),
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    settle(cx);
    assert!(
        cx.debug_bounds("tooltip-card").is_some(),
        "tab hover must show tooltip card"
    );
    super::screen::connect(cx);
    let found = super::screen::Screen::read(cx)
        .with_role("Tooltip")
        .any(|n| n.label() == expected);
    assert!(found, "tooltip must display `{expected}`");
}

fn assert_copy_full_path(
    cx: &mut VisualTestContext,
    shell: &FakeShell,
    selector: &str,
    copy_label: &str,
    expected: &str,
) {
    *shell.clipboard_text.lock() = None;
    side_menus::right_click(cx, selector);
    let labels = side_menus::labels(cx).expect("tab menu should open");
    assert!(labels.contains(&copy_label.to_owned()), "{labels:?}");
    side_menus::pick(cx, copy_label);
    wait_shell("copy full path", || shell.clipboard_text.lock().is_some());
    assert_eq!(shell.clipboard_text.lock().as_deref(), Some(expected));
}

fn assert_close_inside_tab(cx: &mut VisualTestContext, tab_sel: String, close_sel: String) {
    let tab_b = bounds_of(cx, tab_sel);
    let close_b = bounds_of(cx, close_sel);
    assert!(
        close_b.size.width > px(0.)
            && close_b.size.height > px(0.)
            && close_b.left() >= tab_b.left()
            && close_b.right() <= tab_b.right() + px(1.),
        "close button ({close_b:?}) must sit cleanly inside tab bounds ({tab_b:?})"
    );
}

fn set_copy_path_style(cx: &mut VisualTestContext, style: crate::settings::CopyPathStyle) {
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.copy_path_style = style, cx);
        });
    });
    settle(cx);
}

fn tab_index_for_path(ws: &Entity<Workspace>, cx: &VisualTestContext, path: &str) -> usize {
    ws.read_with(cx, |ws, cx| {
        ws.tab_views()
            .enumerate()
            .find(|(_, v)| v.read(cx).display_path() == Some(Path::new(path)))
            .unwrap()
            .0
    })
}

/// Hovering single-pane and docked folder tabs shows the full filepath tooltip (or page title for
/// Home), and right-clicking offers "Copy full path" for folder tabs (omitted on Home) which writes
/// the full path to the clipboard.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn tab_tooltip_shows_full_path_and_copy_full_path_menu_action(cx: &mut TestAppContext) {
    let deep = r"C:\Users\tester\Downloads\DeepFolder";
    let other = r"C:\Projects\Arke";
    let fs = folders(&[deep, other]);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), deep);
    cx.simulate_resize(size(px(1400.), px(800.)));
    wait_active(&ws, cx, deep);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                    st.copy_path_style = crate::settings::CopyPathStyle::Plain;
                },
                cx,
            );
        });
    });
    settle(cx);

    let copy_label = t!("sidebar.copy_full_path").into_owned();

    // 1. Single-pane horizontal tab: hover shows full path tooltip, right-click copies full path.
    let tab0_id = ws.read_with(cx, |ws, _| ws.dock().all_tab_ids()[0]);
    let tab0_sel = format!("dock-tab-{tab0_id}");
    assert_eq!(
        ws.read_with(cx, |ws, cx| ws.tab_tip(0, cx)),
        Some(deep.to_owned())
    );
    assert_hover_tooltip(cx, tab0_sel.clone(), deep);
    assert_copy_full_path(cx, &shell, &tab0_sel, &copy_label, deep);

    set_copy_path_style(cx, crate::settings::CopyPathStyle::Quoted);
    assert_copy_full_path(cx, &shell, &tab0_sel, &copy_label, &format!("\"{deep}\""));

    // Non-folder page (Home): tooltip shows page title, right-click omits "Copy full path".
    set_copy_path_style(cx, crate::settings::CopyPathStyle::Plain);
    open_home(cx, true);
    settle(cx);
    let tab1_id = ws.read_with(cx, |ws, _| ws.dock().all_tab_ids()[1]);
    assert_eq!(
        ws.read_with(cx, |ws, cx| ws.tab_tip(1, cx)),
        Some(t!("home.title").into_owned())
    );
    side_menus::right_click(cx, leak_selector(format!("dock-tab-{tab1_id}")));
    let home_labels = side_menus::labels(cx).expect("home tab menu opens");
    assert!(
        !home_labels.contains(&copy_label),
        "Home tab must not offer Copy full path: {home_labels:?}"
    );
    cx.simulate_keystrokes("escape ctrl-w");
    settle(cx);

    // 2. Docked split mode: hover docked tab shows full path tooltip, right-click copies full path.
    let (left, right) = ws.update_in(cx, |ws, window, cx| {
        let l = ws.promote_to_dock(cx);
        let r = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(other)), window, cx)
            .expect("split right");
        (l, r)
    });
    wait_active(&ws, cx, other);
    let left_tab_id = ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap()[0]);
    let right_tab_id = ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(right).unwrap()[0]);

    let left_sel = format!("dock-tab-{left_tab_id}");
    assert_hover_tooltip(cx, left_sel.clone(), deep);
    assert_copy_full_path(cx, &shell, &left_sel, &copy_label, deep);

    // Switch right docked leaf to Home -> menu omits "Copy full path".
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(right, window, cx);
    });
    settle(cx);
    cx.dispatch_action(crate::workspace::GoHome);
    settle(cx);
    side_menus::right_click(cx, &format!("dock-tab-{right_tab_id}"));
    let dock_home_labels = side_menus::labels(cx).expect("docked home tab menu opens");
    assert!(
        !dock_home_labels.contains(&copy_label),
        "docked Home tab must not offer Copy full path: {dock_home_labels:?}"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
}

/// Regression: tabs never lose their clickable `×` close button — even when pinned, when inactive,
/// or when holding a very long folder name inside a narrow docked pane — and dragging tabs in dock
/// mode never shows the floating "Drop here to pin" zone.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn tabs_always_keep_clickable_close_button_even_when_pinned_or_narrow_and_no_dock_pin_zone(
    cx: &mut TestAppContext,
) {
    let long_dir = r"C:\VeryLongParentFolderName\ExtremelyLongSubfolderNameThatMustTruncateWithoutClippingClose";
    let dirs = [r"C:\one", long_dir, r"C:\two", r"C:\three"];
    let (ws, cx) = dock_window(cx, &dirs, 760., 600.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Horizontal,
                cx,
            );
        });
    });
    settle(cx);

    // 1. Single-pane horizontal strip: pin tab 0 and verify its `×` button stays visible & closes it.
    open_more_tabs(&ws, cx, &[long_dir]);
    let tab0_id = ws.read_with(cx, |ws, _| ws.dock().all_tab_ids()[0]);
    ws.update(cx, |ws, cx| ws.toggle_pin(0, cx));
    settle(cx);
    assert_close_inside_tab(
        cx,
        format!("dock-tab-{tab0_id}"),
        format!("dock-tab-close-{tab0_id}"),
    );
    let pinned_close_b = bounds_of(cx, format!("dock-tab-close-{tab0_id}"));
    cx.simulate_click(pinned_close_b.center(), Modifiers::none());
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.tab_views().count()), 1);
    assert_eq!(active_folder(&ws, cx), long_dir);

    // 2. Docked split mode in a narrow window with 3 tabs in one narrow leaf (including a pinned
    //    tab AND the very long folder name tab).
    let (left, _right) = ws.update_in(cx, |ws, window, cx| {
        let l = ws.promote_to_dock(cx);
        let r = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\two")), window, cx)
            .expect("split right");
        ws.open_folder_in_dock_leaf(l, p(r"C:\one"), window, cx);
        ws.open_folder_in_dock_leaf(l, p(r"C:\three"), window, cx);
        (l, r)
    });
    wait_active(&ws, cx, r"C:\three");

    let left_tabs = ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec());
    let [long_tab_id, other_tab_id, third_tab_id] = [left_tabs[0], left_tabs[1], left_tabs[2]];
    let long_index = tab_index_for_path(&ws, cx, long_dir);
    ws.update(cx, |ws, cx| ws.toggle_pin(long_index, cx));
    settle(cx);

    // Dragging an unpinned tab in dock mode must NOT show the floating "Drop here to pin" zone.
    begin_drag(cx, format!("dock-tab-{other_tab_id}"));
    assert!(
        cx.debug_bounds("tab-pin-drop").is_none(),
        "dock mode must never show the floating pin drop zone during tab drags"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    cx.simulate_mouse_up(
        point(px(400.), px(300.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    settle(cx);

    // Every tab in the narrow docked leaf keeps its `×` strictly inside its visible bounds.
    for tab_id in [long_tab_id, other_tab_id, third_tab_id] {
        assert_close_inside_tab(
            cx,
            format!("dock-tab-{tab_id}"),
            format!("dock-tab-close-{tab_id}"),
        );
    }

    // Clicking `×` on the pinned long-name docked tab closes it cleanly.
    let close_long = bounds_of(cx, format!("dock-tab-close-{long_tab_id}"));
    cx.simulate_click(close_long.center(), Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![other_tab_id, third_tab_id]
    );
    assert_dock_invariants(&ws, cx);

    // Pin `other_tab_id` too and verify middle-clicking closes it cleanly.
    let other_index = tab_index_for_path(&ws, cx, r"C:\one");
    ws.update(cx, |ws, cx| ws.toggle_pin(other_index, cx));
    settle(cx);
    let other_b = bounds_of(cx, format!("dock-tab-{other_tab_id}"));
    cx.simulate_mouse_down(other_b.center(), MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(other_b.center(), MouseButton::Middle, Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec()),
        vec![third_tab_id]
    );
    assert_dock_invariants(&ws, cx);
}

fn assert_dock_tab_controls_non_overlapping(cx: &mut VisualTestContext, tab_id: u64) {
    let tab_b = bounds_of(cx, format!("dock-tab-{tab_id}"));
    let icon_b = bounds_of(cx, format!("dock-tab-icon-{tab_id}"));
    let close_b = bounds_of(cx, format!("dock-tab-close-{tab_id}"));
    let pin_b = cx.debug_bounds(leak_selector(format!("dock-tab-pin-{tab_id}")));
    let expected_min = crate::theme::scaled_px(if pin_b.is_some() { 96. } else { 72. });
    assert!(
        tab_b.size.width >= expected_min - px(0.5),
        "tab {tab_id} width ({:?}) must respect minimum floor ({expected_min:?})",
        tab_b.size.width
    );
    assert!(
        close_b.left() >= tab_b.left() && close_b.right() <= tab_b.right() + px(1.),
        "close ({close_b:?}) must fit strictly inside tab ({tab_b:?})"
    );
    if let Some(pin_b) = pin_b {
        assert!(
            icon_b.right() <= pin_b.left() + px(0.5),
            "icon ({icon_b:?}) must not overlap pin ({pin_b:?})"
        );
        assert!(
            pin_b.right() <= close_b.left() + px(0.5),
            "pin ({pin_b:?}) must not overlap close ({close_b:?})"
        );
    } else {
        assert!(
            icon_b.right() <= close_b.left() + px(0.5),
            "icon ({icon_b:?}) must not overlap close ({close_b:?})"
        );
    }
}

/// Regression: opening 6 tabs (including pinned tabs and long folder names) inside a narrow
/// docked leaf keeps icon, pin, and close buttons strictly non-overlapping inside every tab's
/// bounds (with horizontal scroll instead of crushing tabs), exposes `sidebar.tab_pinned` to
/// screen readers on pinned docked tabs, and closes cleanly on clicking `×`.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn narrow_docked_leaf_with_many_tabs_scrolls_without_overlapping_controls(cx: &mut TestAppContext) {
    let long_a = r"C:\VeryLongParentFolder\ExtremelyLongPinnedFolderNameThatMustTruncateCleanly";
    let long_b = r"C:\AnotherLongParent\SecondExtremelyLongFolderNameForNarrowDockedTab";
    let dirs = [
        long_a,
        long_b,
        r"C:\tab3",
        r"C:\tab4",
        r"C:\tab5",
        r"C:\tab6",
        r"C:\right_pane",
    ];
    let (ws, cx) = dock_window(cx, &dirs, 760., 600.);

    let (left, _right) = ws.update_in(cx, |ws, window, cx| {
        let l = ws.promote_to_dock(cx);
        let r = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\right_pane")), window, cx)
            .expect("split right");
        for dir in &dirs[1..6] {
            ws.open_folder_in_dock_leaf(l, p(dir), window, cx);
        }
        (l, r)
    });
    wait_active(&ws, cx, r"C:\tab6");

    // Pin two tabs in the narrow left leaf (including `long_a`).
    let long_a_ix = tab_index_for_path(&ws, cx, long_a);
    ws.update(cx, |ws, cx| ws.toggle_pin(long_a_ix, cx));
    let tab3_ix = tab_index_for_path(&ws, cx, r"C:\tab3");
    ws.update(cx, |ws, cx| ws.toggle_pin(tab3_ix, cx));
    settle(cx);

    let left_tabs = ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().to_vec());
    assert_eq!(left_tabs.len(), 6);

    // Scroll container never overlaps the `+` button on the right of the strip.
    let strip_b = bounds_of(cx, format!("dock-tab-strip-{}", left.0));
    let scroll_b = bounds_of(cx, format!("dock-tab-scroll-{}", left.0));
    let add_b = bounds_of(cx, format!("dock-leaf-new-tab-{}", left.0));
    assert!(
        scroll_b.right() <= add_b.left() + px(1.),
        "scroll container ({scroll_b:?}) must not overlap `+` ({add_b:?})"
    );
    assert!(
        add_b.right() <= strip_b.right() + px(1.),
        "`+` ({add_b:?}) must sit inside strip ({strip_b:?})"
    );

    for &tab_id in &left_tabs {
        assert_dock_tab_controls_non_overlapping(cx, tab_id);
    }

    // Screen-reader parity: pinned docked tab announces `sidebar.tab_pinned` in its description.
    super::screen::connect(cx);
    let pinned_label = t!("sidebar.tab_pinned").into_owned();
    let long_a_name = Path::new(long_a)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        super::screen::Screen::read(cx)
            .with_role("Tab")
            .any(|n| n.label() == long_a_name && n.description().contains(&pinned_label)),
        "pinned docked tab must expose `{pinned_label}` in aria_description"
    );

    // Activate the first pinned tab so the scrollable strip reveals it, then clicking `×` closes it.
    let first_id = left_tabs[0];
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_tab(left, first_id, window, cx);
    });
    settle(cx);
    let first_close = bounds_of(cx, format!("dock-tab-close-{first_id}"));
    cx.simulate_click(first_close.center(), Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(left).unwrap().len()),
        5
    );
    assert_dock_invariants(&ws, cx);
}

/// Regression: clicking `×` on a pinned sole tab in a 2-leaf dock collapses that leaf back to
/// single-pane mode cleanly, and clicking `×` on the last remaining tab under
/// `LastTabAction::Home` transitions to Home instead of closing the window.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn clicking_close_on_pinned_sole_dock_tab_collapses_leaf_and_last_tab_home(
    cx: &mut TestAppContext,
) {
    let dirs = [r"C:\alpha", r"C:\beta"];
    let (ws, cx) = dock_window(cx, &dirs, 1200., 700.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                    st.last_tab = crate::settings::LastTabAction::Home;
                },
                cx,
            );
        });
    });
    settle(cx);

    let (left, _right, tab_a) = ws.update_in(cx, |ws, window, cx| {
        let l = ws.promote_to_dock(cx);
        let r = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\beta")), window, cx)
            .expect("split right");
        let tab_a = ws.dock().leaf_tabs(l).unwrap()[0];
        (l, r, tab_a)
    });
    wait_active(&ws, cx, r"C:\beta");

    // Pin the sole tab in the left leaf and click its `×` close button.
    let a_ix = tab_index_for_path(&ws, cx, r"C:\alpha");
    ws.update(cx, |ws, cx| ws.toggle_pin(a_ix, cx));
    settle(cx);
    let close_a = bounds_of(cx, format!("dock-tab-close-{tab_a}"));
    cx.simulate_click(close_a.center(), Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_count()),
        1,
        "closing the pinned sole tab of leaf {:?} must collapse dock to 1 leaf",
        left
    );
    assert_eq!(pane_folders(&ws, cx), [r"C:\beta"]);

    // Pin the last remaining single-pane tab and click its `×` under LastTabAction::Home.
    let last_tab_id = ws.read_with(cx, |ws, _| {
        let dock = ws.dock();
        dock.leaf_tabs(dock.active_leaf).unwrap()[0]
    });
    ws.update(cx, |ws, cx| ws.toggle_pin(0, cx));
    settle(cx);
    assert_close_inside_tab(
        cx,
        format!("dock-tab-{last_tab_id}"),
        format!("dock-tab-close-{last_tab_id}"),
    );
    let close_last = bounds_of(cx, format!("dock-tab-close-{last_tab_id}"));
    cx.simulate_click(close_last.center(), Modifiers::none());
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.tab_views().count()), 1);
    assert_eq!(
        shown_page(cx),
        Some(t!("home.title").into_owned()),
        "closing the last tab under LastTabAction::Home must open Home"
    );
}

/// Unified Top + Sidebar Tabs Grouped by Pane:
/// - In a 3-pane dock (`Pane 1`, `Pane 2`, `Pane 3`), BOTH per-pane top dock strips AND the
///   sidebar's pane-grouped Tabs section are visible simultaneously.
/// - Each pane's tabs appear indented beneath its `Pane N` header in exact reading order.
/// - Clicking a tab under `Pane 2` activates BOTH `Pane 2` AND that tab.
/// - Clicking the `Pane 1` header activates `Pane 1`.
/// - Clicking `×` on a tab under `Pane 2` closes it (and collapses `Pane 2` when its sole tab
///   closes).
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
#[expect(
    clippy::too_many_lines,
    reason = "verifies sidebar pane-grouped tabs alongside simultaneous dock tab strips"
)]
fn sidebar_tabs_grouped_by_pane_with_dock_strips_simultaneously(cx: &mut TestAppContext) {
    let dirs = [
        r"C:\downloads",
        r"C:\pictures",
        r"C:\documents",
        r"C:\music",
        r"C:\videos",
    ];
    let (ws, cx) = dock_window(cx, &dirs, 1440., 960.);

    // Build a 3-pane dock:
    // Pane 1: downloads, pictures
    // Pane 2: documents, music
    // Pane 3: videos (sole tab)
    let (leaf1, leaf2, leaf3) = ws.update_in(cx, |ws, window, cx| {
        let l1 = ws.promote_to_dock(cx);
        ws.open_folder_in_dock_leaf(l1, p(r"C:\pictures"), window, cx);
        let l2 = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\documents")), window, cx)
            .expect("split pane 2");
        ws.open_folder_in_dock_leaf(l2, p(r"C:\music"), window, cx);
        let l3 = ws
            .split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\videos")), window, cx)
            .expect("split pane 3");
        (l1, l2, l3)
    });
    wait_active(&ws, cx, r"C:\videos");
    settle(cx);

    // Per-pane dock strips AND sidebar Tabs section are both visible simultaneously; toggle gone.
    for leaf in [leaf1, leaf2, leaf3] {
        assert!(
            cx.debug_bounds(Box::leak(
                format!("dock-tab-strip-{}", leaf.0).into_boxed_str()
            ))
            .is_some(),
            "dock strip for leaf {} visible",
            leaf.0
        );
    }
    assert!(cx.debug_bounds("tabs-header").is_some());
    assert!(
        cx.debug_bounds("toggle-tab-layout").is_none(),
        "tab layout toggle button removed"
    );

    let g1 = bounds_of(cx, "sidebar-pane-group-1".to_owned());
    let g2 = bounds_of(cx, "sidebar-pane-group-2".to_owned());
    let g3 = bounds_of(cx, "sidebar-pane-group-3".to_owned());
    assert!(
        g1.bottom() < g2.top() && g2.bottom() < g3.top(),
        "Pane 1 -> Pane 2 -> Pane 3 stacked vertically: g1={g1:?}, g2={g2:?}, g3={g3:?}"
    );

    let ix_dl = tab_index_for_path(&ws, cx, r"C:\downloads");
    let ix_pic = tab_index_for_path(&ws, cx, r"C:\pictures");
    let ix_doc = tab_index_for_path(&ws, cx, r"C:\documents");
    let ix_mus = tab_index_for_path(&ws, cx, r"C:\music");
    let ix_vid = tab_index_for_path(&ws, cx, r"C:\videos");

    let b_dl = bounds_of(cx, format!("sidebar-tab-{ix_dl}"));
    let b_pic = bounds_of(cx, format!("sidebar-tab-{ix_pic}"));
    let b_doc = bounds_of(cx, format!("sidebar-tab-{ix_doc}"));
    let b_mus = bounds_of(cx, format!("sidebar-tab-{ix_mus}"));
    let b_vid = bounds_of(cx, format!("sidebar-tab-{ix_vid}"));

    // Exact grouping & indentation beneath each pane header.
    assert!(
        b_dl.top() >= g1.bottom() - px(1.)
            && b_pic.top() >= b_dl.bottom() - px(1.)
            && b_pic.bottom() <= g2.top() + px(1.),
        "Pane 1 tabs sit between Pane 1 and Pane 2 headers"
    );
    assert!(
        b_doc.top() >= g2.bottom() - px(1.)
            && b_mus.top() >= b_doc.bottom() - px(1.)
            && b_mus.bottom() <= g3.top() + px(1.),
        "Pane 2 tabs sit between Pane 2 and Pane 3 headers"
    );
    assert!(
        b_vid.top() >= g3.bottom() - px(1.),
        "Pane 3 tab sits beneath Pane 3 header"
    );
    for tab_b in [b_dl, b_pic, b_doc, b_mus, b_vid] {
        assert!(
            tab_b.left() > g1.left(),
            "sidebar tabs are subtly indented beneath their pane header: {tab_b:?} vs {g1:?}"
        );
    }

    // Clicking `documents` under `Pane 2` activates BOTH `Pane 2` AND `documents`.
    cx.simulate_click(
        point(b_doc.left() + px(24.), b_doc.center().y),
        Modifiers::none(),
    );
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().active_leaf),
        leaf2,
        "clicking tab under Pane 2 must switch active pane to Pane 2"
    );
    assert_eq!(
        ws.read_with(cx, |ws, cx| ws
            .active_view()
            .read(cx)
            .display_path()
            .map(Path::to_path_buf)),
        Some(p(r"C:\documents")),
        "clicking tab under Pane 2 must activate that tab"
    );

    // Clicking the `Pane 1` header activates `Pane 1`.
    cx.simulate_click(g1.center(), Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().active_leaf),
        leaf1,
        "clicking Pane 1 header must activate Pane 1"
    );

    // Clicking `×` on `music` under `Pane 2` closes `music`, leaving `documents` in `Pane 2`.
    let close_mus = bounds_of(cx, format!("sidebar-tab-close-{ix_mus}"));
    cx.simulate_click(close_mus.center(), Modifiers::none());
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 3);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(leaf2).unwrap().len()),
        1
    );

    // Clicking `×` on `documents` (now the sole tab of `Pane 2`) closes it and collapses `Pane 2`,
    // leaving 2 pane groups (`Pane 1` and `Pane 2`, no `Pane 3`).
    let ix_doc_now = tab_index_for_path(&ws, cx, r"C:\documents");
    let close_doc = bounds_of(cx, format!("sidebar-tab-close-{ix_doc_now}"));
    cx.simulate_click(close_doc.center(), Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_count()),
        2,
        "closing sole tab of Pane 2 collapses that pane"
    );
    assert!(cx.debug_bounds("sidebar-pane-group-1").is_some());
    assert!(cx.debug_bounds("sidebar-pane-group-2").is_some());
    assert!(
        cx.debug_bounds("sidebar-pane-group-3").is_none(),
        "Pane 3 group removed after collapse"
    );
    assert_dock_invariants(&ws, cx);
}

/// Always-Dock Preview Pane works uniformly across 1-pane, 2-pane, and 3-pane docked layouts:
/// - In 1-pane mode, `preview-pane` renders inside the single docked pane.
/// - Splitting to 2 panes and 3 panes switches seamlessly to the unified right-hand `shared-preview`
///   without overlapping panes, following whichever docked pane is active.
/// - Toggling `preview_pane` off hides it cleanly, and collapsing 3 -> 2 -> 1 leaf restores the
///   per-pane preview and sidebar pane groups (`Pane 1`, `Pane 2`, `Pane 3`) in lockstep.
#[gpui::test]
fn preview_pane_works_across_1_2_and_3_docked_panes(cx: &mut TestAppContext) {
    let dirs = [r"C:\one", r"C:\two", r"C:\three"];
    let (ws, cx) = dock_window(cx, &dirs, 1600., 900.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    settle(cx);

    // 1-pane always-dock: single leaf, per-pane preview-pane drawn, Pane 1 in sidebar.
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 1);
    assert!(cx.debug_bounds("dock-area").is_some());
    assert!(
        cx.debug_bounds("preview-pane").is_some(),
        "1-pane always-dock must render preview-pane"
    );
    assert!(cx.debug_bounds("shared-preview").is_none());
    assert!(cx.debug_bounds("sidebar-pane-group-1").is_some());
    assert!(cx.debug_bounds("sidebar-pane-group-2").is_none());

    // 2-pane dock: unified right-hand shared-preview renders, Pane 1 & Pane 2 in sidebar.
    let (leaf1, leaf2) = ws.update_in(cx, |ws, window, cx| {
        let l1 = ws.dock().active_leaf;
        let l2 = ws
            .split_pane_in_direction(DockAxis::Horizontal, Some(p(r"C:\two")), window, cx)
            .expect("leaf2");
        (l1, l2)
    });
    wait_active(&ws, cx, r"C:\two");
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert!(
        cx.debug_bounds("shared-preview").is_some(),
        "2-pane dock must render shared-preview"
    );
    assert!(cx.debug_bounds("sidebar-pane-group-1").is_some());
    assert!(cx.debug_bounds("sidebar-pane-group-2").is_some());

    // 3-pane dock (L-shape): shared-preview still renders and follows active pane.
    let leaf3 = ws.update_in(cx, |ws, window, cx| {
        ws.split_pane_in_direction(DockAxis::Vertical, Some(p(r"C:\three")), window, cx)
            .expect("leaf3")
    });
    wait_active(&ws, cx, r"C:\three");
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 3);
    assert!(
        cx.debug_bounds("shared-preview").is_some(),
        "3-pane dock must render shared-preview"
    );
    assert!(cx.debug_bounds("sidebar-pane-group-3").is_some());

    // Switching active pane to leaf1 keeps shared-preview active and moves preview host to leaf1.
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(leaf1, window, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("shared-preview").is_some());
    assert!(ws.read_with(cx, |ws, cx| {
        ws.active_view().read(cx).pane.preview_host.is_some()
    }));

    // Toggling preview_pane off hides shared-preview; toggling back on shows it again.
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.preview_pane = false, cx));
    });
    settle(cx);
    assert!(cx.debug_bounds("shared-preview").is_none());
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    settle(cx);
    assert!(cx.debug_bounds("shared-preview").is_some());

    // Collapse leaf3 and leaf2 -> back to 1-pane always-dock with per-pane preview-pane restored.
    ws.update_in(cx, |ws, window, cx| {
        let t3 = ws.dock().leaf_tabs(leaf3).unwrap()[0];
        let t2 = ws.dock().leaf_tabs(leaf2).unwrap()[0];
        ws.close_tab_by_id(t3, window, cx);
        ws.close_tab_by_id(t2, window, cx);
    });
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 1);
    assert!(cx.debug_bounds("shared-preview").is_none());
    assert!(
        cx.debug_bounds("preview-pane").is_some(),
        "collapsing back to 1 pane must restore preview-pane"
    );
    assert!(cx.debug_bounds("sidebar-pane-group-1").is_some());
    assert!(cx.debug_bounds("sidebar-pane-group-2").is_none());
    assert_dock_invariants(&ws, cx);
}

/// Opening Settings, Recycle Bin, What's New, or Welcome while in multi-pane mode keeps all
/// docked panes visible (never dropping to single-pane mode), allows multiple panes to show
/// independent Settings views simultaneously, and supports Alt+Arrows / Ctrl+Alt+T / Escape per
/// pane.
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies multi-pane Settings/pages behavior across splits, navigation, and closing"
)]
fn settings_and_pages_stay_in_multi_pane_and_support_multiple_settings_panes(
    cx: &mut TestAppContext,
) {
    let root = if cfg!(windows) { r"C:\mp" } else { "/mp" };
    let fs = FakeFs::new();
    fs.insert_dir(root, vec![file("a.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, fs, shell, root);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "initial load", loaded(root));
    cx.simulate_resize(size(px(1400.), px(900.)));
    settle(cx);

    // Split into 2 docked panes side by side (leaf1 = left, leaf2 = right active).
    let leaf1 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    let leaf2 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    assert_ne!(leaf1, leaf2);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);

    // Open Settings in leaf2 -> both docked panes stay drawn side by side, unfocused leaf1 is
    // dimmed, and the narrow split Settings pane automatically compacts its category rail on open!
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.settings_panels_for_test().len()),
        1
    );
    let b1 = bounds_of(cx, format!("dock-leaf-{}", leaf1.0));
    let b2 = bounds_of(cx, format!("dock-leaf-{}", leaf2.0));
    assert!(
        b1.size.width > px(100.) && b2.size.width > px(100.) && b2.left() >= b1.right() - px(4.),
        "both panes remain rendered side-by-side when Settings opens: b1={b1:?} b2={b2:?}"
    );
    assert!(
        cx.debug_bounds("unfocused-pane").is_some(),
        "unfocused sibling pane must stay dimmed while Settings is active"
    );
    let nav_b = bounds_of(cx, "settings-nav".to_owned());
    assert!(
        nav_b.size.width <= crate::theme::scaled_px(60.),
        "narrow split Settings pane (~{}px) must compact category rail on initial open, got {:?}",
        f32::from(b2.size.width),
        nav_b.size.width
    );

    // Alt+Left moves focus out of the Settings pane into leaf1 (folder pane).
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().active_leaf), leaf1);

    // Open Settings in leaf1 too -> two independent Settings panes open simultaneously!
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    let panels = ws.read_with(cx, |ws, _| ws.settings_panels_for_test());
    assert_eq!(panels.len(), 2, "two Settings panes open at once");
    assert_ne!(panels[0].entity_id(), panels[1].entity_id());

    // Pressing Tab repeatedly while focused in leaf1's Settings stays isolated inside leaf1's
    // Settings pane and never leaks focus into leaf2's Settings pane.
    let active_panel = ws
        .read_with(cx, |ws, _| ws.settings_panel_for_test())
        .expect("leaf1 settings panel");
    let other_panel = panels
        .iter()
        .find(|p| p.entity_id() != active_panel.entity_id())
        .expect("leaf2 settings panel")
        .clone();
    for _ in 0..8 {
        cx.simulate_keystrokes("tab");
        settle(cx);
        let (in_active, in_other) = cx.update(|window, cx| {
            use gpui::Focusable as _;
            let active_f = active_panel.focus_handle(cx);
            let other_f = other_panel.focus_handle(cx);
            (
                active_f.contains_focused(window, cx),
                other_f.contains_focused(window, cx),
            )
        });
        assert!(in_active, "Tab must stay inside the focused Settings pane");
        assert!(
            !in_other,
            "Tab must never leak into the sibling Settings pane"
        );
    }

    // Pressing Ctrl+Alt+T while focused in a Settings pane splits a 3rd pane below!
    cx.simulate_keystrokes("ctrl-alt-t");
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().leaf_count()),
        3,
        "splitting below works while focused on a Settings pane"
    );
    let leaf3 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    let t3 = ws.read_with(cx, |ws, _| ws.dock().leaf_tabs(leaf3).unwrap()[0]);
    ws.update_in(cx, |ws, window, cx| ws.close_tab_by_id(t3, window, cx));
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);

    // Closing Settings in leaf1 closes ONLY leaf1's Settings tab; leaf2's Settings stays open.
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(leaf1, window, cx);
    });
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.settings_panels_for_test().len()),
        1,
        "closing Settings in pane 1 leaves pane 2's Settings open"
    );
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);

    // Opening Recycle Bin, What's New, and Welcome in leaf1 also keeps multi-pane mode intact.
    super::recycle_bin::read_bin(cx);
    open_recycle(cx);
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert!(cx.debug_bounds("recycle-page").is_some());
    assert!(bounds_of(cx, format!("dock-leaf-{}", leaf2.0)).size.width > px(100.));

    ws.update_in(cx, |ws, window, cx| {
        ws.open_whats_new(crate::workspace::whats_new_page::Mode::Browse, window, cx);
    });
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert!(
        ws.read_with(cx, |ws, _| ws.whats_new_open()),
        "What's New must open inside its docked pane"
    );
    assert!(bounds_of(cx, format!("dock-leaf-{}", leaf2.0)).size.width > px(100.));

    cx.dispatch_action(crate::workspace::OpenSetupGuide);
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);
    assert!(cx.debug_bounds("welcome-tab").is_some());
    assert!(bounds_of(cx, format!("dock-leaf-{}", leaf2.0)).size.width > px(100.));

    assert_dock_invariants(&ws, cx);
}

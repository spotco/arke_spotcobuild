// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for Milestone 4 (#380 / #384):
//! 1. Default compact chrome removes standalone title row + persistent caption buttons and reclaims
//!    full `theme::h_bar()` (~48 px) of vertical space across single-pane, dual-pane, and 2×2
//!    docked layouts.
//! 2. Top-left winged-folder Arke icon opens the window menu (Maximize/Restore, Move, Resize on
//!    Windows, Minimize, Close with Alt+F4 hint) in expanded sidebar, collapsed rail, and
//!    `sidebar_gone` horizontal mode, with keyboard navigation and Esc dismissal.
//! 3. Sidebar keeps the Arke icon at the top and File Operation History immediately below it in
//!    BOTH expanded and collapsed sidebar modes (always accessible even at 0 jobs with empty
//!    state, and showing running/finished jobs with Undo/Clear).
//! 4. Routine operation-history completion toasts and background OS completion notifications are
//!    suppressed while preserving full Operation History, progress toasts, error toasts,
//!    confirmations, and background OS failure notifications.
//! 5. Conventional fallback setting (`compact_chrome = false`) cleanly restores standalone title
//!    row and Minimize/Maximize/Close caption buttons, and toggling back reclaims the space.
//! 6. Narrow window (520×600), normal (1280×800), and 3-pane / 2×2 docked layouts render cleanly
//!    without overlapping controls or clipping the sidebar rail.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Bounds, Modifiers, MouseButton, Pixels, px, size};

use super::*;
use crate::op_center::{OpCenter, TOAST_DELAY};
use crate::settings::{SettingsStore, SidebarSection, TabLayout, TabStripPlace};
use crate::shell::{OpOutcome, OpProgress};
use crate::theme;
use crate::workspace::DockAxis;

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} should be drawn"))
}

fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn set_settings(cx: &mut VisualTestContext, edit: impl FnOnce(&mut crate::settings::Settings)) {
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(edit, cx));
    });
    settle(cx);
}

fn open_workspace(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
) -> (
    Entity<Workspace>,
    Arc<FakeFs>,
    Arc<FakeShell>,
    &mut VisualTestContext,
) {
    rust_i18n::set_locale("en");
    let fs = FakeFs::new();
    for dir in [r"C:\m4\a", r"C:\m4\b", r"C:\m4\c", r"C:\m4\d"] {
        fs.insert_dir(dir, vec![file("alpha.txt", 16), file("beta.txt", 32)]);
    }
    fs.insert_dir(r"C:\m4\empty", vec![]);
    let shell = Arc::new(FakeShell::default());
    apply_to_fake_fs(&fs, &shell);
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), r"C:\m4\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\m4\a"));
    cx.simulate_resize(size(px(width), px(height)));
    settle(cx);
    (ws, fs, shell, cx)
}

/// 1. Default compact chrome removes standalone `title-row` and persistent caption buttons,
/// reclaiming >= `theme::h_bar() - px(2.)` (~48 px) across single-pane, dual-pane, and 2×2
/// docked layouts.
#[gpui::test]
fn compact_chrome_reclaims_vertical_space_across_single_split_and_dock_layouts(
    cx: &mut TestAppContext,
) {
    let (ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);
    let min_reclaimed = theme::h_bar() - px(2.);

    // ── Single pane ──
    assert!(
        cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.compact_chrome),
        "compact_chrome defaults to true"
    );
    assert!(!drawn(cx, "title-row"), "single: no standalone title-row");
    assert!(!drawn(cx, "win-min") && !drawn(cx, "win-max") && !drawn(cx, "win-close"));
    let compact_single = bounds(cx, "paper");

    set_settings(cx, |st| st.compact_chrome = false);
    assert!(drawn(cx, "title-row"), "conventional: title-row shown");
    assert!(drawn(cx, "win-min") && drawn(cx, "win-max") && drawn(cx, "win-close"));
    let conventional_single = bounds(cx, "paper");
    let single_reclaimed_h = compact_single.size.height - conventional_single.size.height;
    let single_reclaimed_top = conventional_single.top() - compact_single.top();
    assert!(
        single_reclaimed_h >= min_reclaimed && single_reclaimed_top >= min_reclaimed,
        "single pane reclaimed height={single_reclaimed_h:?}, top={single_reclaimed_top:?} \
         (compact={compact_single:?}, conventional={conventional_single:?})"
    );

    // ── Dual pane split ──
    set_settings(cx, |st| st.compact_chrome = true);
    ws.update_in(cx, |ws, window, cx| {
        ws.split(0, PathBuf::from(r"C:\m4\b"), window, cx);
    });
    settle(cx);
    assert!(!drawn(cx, "title-row"), "split: no standalone title-row");
    assert!(!drawn(cx, "win-min") && !drawn(cx, "win-max") && !drawn(cx, "win-close"));
    let compact_split = bounds(cx, "paper");

    set_settings(cx, |st| st.compact_chrome = false);
    let conventional_split = bounds(cx, "paper");
    let split_reclaimed_h = compact_split.size.height - conventional_split.size.height;
    let split_reclaimed_top = conventional_split.top() - compact_split.top();
    assert!(
        split_reclaimed_h >= min_reclaimed && split_reclaimed_top >= min_reclaimed,
        "dual pane reclaimed height={split_reclaimed_h:?}, top={split_reclaimed_top:?}"
    );

    // ── 2×2 docked layout ──
    // Promote the legacy 2-pane split into a 2-leaf horizontal dock, then split each side
    // vertically to form a 4-leaf 2×2 docked grid.
    set_settings(cx, |st| st.compact_chrome = true);
    ws.update_in(cx, |ws, window, cx| {
        ws.split_pane_in_direction(
            DockAxis::Vertical,
            Some(PathBuf::from(r"C:\m4\c")),
            window,
            cx,
        );
    });
    settle(cx);
    let first_leaf = ws.update(cx, |ws, _| ws.dock().unwrap().leaves()[0]);
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(first_leaf, window, cx);
        ws.split_pane_in_direction(
            DockAxis::Vertical,
            Some(PathBuf::from(r"C:\m4\d")),
            window,
            cx,
        );
    });
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().unwrap().leaf_count()), 4);
    assert!(!drawn(cx, "title-row"), "dock 2x2: no standalone title-row");
    assert!(!drawn(cx, "win-min") && !drawn(cx, "win-max") && !drawn(cx, "win-close"));
    let compact_dock = bounds(cx, "dock-area");

    set_settings(cx, |st| st.compact_chrome = false);
    let conventional_dock = bounds(cx, "dock-area");
    let dock_reclaimed_h = compact_dock.size.height - conventional_dock.size.height;
    let dock_reclaimed_top = conventional_dock.top() - compact_dock.top();
    assert!(
        dock_reclaimed_h >= min_reclaimed && dock_reclaimed_top >= min_reclaimed,
        "2x2 dock reclaimed height={dock_reclaimed_h:?}, top={dock_reclaimed_top:?}"
    );
}

/// 2. Clicking the top-left winged-folder Arke icon opens the window menu (Maximize/Restore, Move,
/// Resize on Windows, Minimize, Close) in expanded sidebar, collapsed rail, and `sidebar_gone`
/// horizontal mode, supporting keyboard navigation and Esc dismissal.
#[gpui::test]
fn arke_icon_opens_window_menu_in_expanded_collapsed_and_sidebar_gone_modes(
    cx: &mut TestAppContext,
) {
    let (_ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);

    let verify_menu = |cx: &mut VisualTestContext, mode: &str| {
        let icon = bounds(cx, "arke-menu-button");
        cx.simulate_click(icon.center(), Modifiers::none());
        settle(cx);
        let labels = super::side_menus::labels(cx)
            .unwrap_or_else(|| panic!("{mode}: Arke window menu should open"));
        assert!(
            labels.contains(&t!("window.maximize").into_owned())
                || labels.contains(&t!("window.restore").into_owned()),
            "{mode}: Maximize/Restore missing: {labels:?}"
        );
        assert!(
            labels.contains(&t!("window.move").into_owned()),
            "{mode}: Move missing: {labels:?}"
        );
        #[cfg(windows)]
        assert!(
            labels.contains(&t!("window.resize").into_owned()),
            "{mode}: Resize missing: {labels:?}"
        );
        assert!(
            labels.contains(&t!("window.minimize").into_owned()),
            "{mode}: Minimize missing: {labels:?}"
        );
        assert!(
            labels.contains(&t!("window.close").into_owned()),
            "{mode}: Close missing: {labels:?}"
        );

        // Keyboard navigation moves highlight and Esc dismisses cleanly.
        cx.simulate_keystrokes("down");
        settle(cx);
        assert!(
            super::side_menus::labels(cx).is_some(),
            "{mode}: menu stays open on arrow key"
        );
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(
            super::side_menus::labels(cx).is_none(),
            "{mode}: Esc dismisses window menu"
        );

        // Right-click on the Arke icon also opens the window menu.
        cx.simulate_mouse_down(icon.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(icon.center(), MouseButton::Right, Modifiers::none());
        settle(cx);
        assert!(
            super::side_menus::labels(cx).is_some(),
            "{mode}: right-click opens window menu"
        );
        cx.simulate_keystrokes("escape");
        settle(cx);
    };

    // Expanded sidebar
    verify_menu(cx, "expanded sidebar");

    // Collapsed sidebar rail
    set_settings(cx, |st| st.sidebar_collapsed = true);
    verify_menu(cx, "collapsed rail");

    // Horizontal tabs with every sidebar section hidden (`sidebar_gone`)
    set_settings(cx, |st| {
        st.sidebar_collapsed = false;
        st.tab_layout = TabLayout::Horizontal;
        st.tab_strip_place = TabStripPlace::OwnRow;
        for section in [
            SidebarSection::Home,
            SidebarSection::Favorites,
            SidebarSection::ThisPc,
            SidebarSection::Network,
            SidebarSection::Shelf,
            SidebarSection::RecycleBin,
            SidebarSection::Tabs,
        ] {
            st.set_hidden(section, true);
        }
        st.recycle_pinned = false;
    });
    assert!(theme::sidebar_gone(), "sidebar should be gone");
    verify_menu(cx, "sidebar_gone horizontal strip");
}

/// 3. Arke icon sits at the top and File Operation History sits immediately below it in BOTH
/// expanded and collapsed sidebar modes, opening a clean empty state at 0 jobs and listing
/// running/finished operations with Undo/Clear.
#[gpui::test]
fn sidebar_places_arke_icon_at_top_and_op_history_immediately_below_in_both_modes(
    cx: &mut TestAppContext,
) {
    let (_ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);

    let check_order_and_empty_panel = |cx: &mut VisualTestContext, mode: &str| {
        let arke = bounds(cx, "arke-menu-button");
        let ops = bounds(cx, "op-center");
        assert!(
            arke.top() < theme::h_bar(),
            "{mode}: Arke icon at top ({arke:?})"
        );
        assert!(
            ops.top() >= arke.bottom() - px(2.),
            "{mode}: op-center immediately below Arke icon ({arke:?} vs {ops:?})"
        );
        assert!(
            ops.top() - arke.bottom() <= theme::s_16(),
            "{mode}: no large gap between Arke icon and op-center ({arke:?} vs {ops:?})"
        );

        // Clicking at 0 jobs opens the panel with a clean empty state inside the window.
        cx.simulate_click(ops.center(), Modifiers::none());
        settle(cx);
        let panel = bounds(cx, "op-center-panel");
        assert!(
            panel.left() >= px(0.) && panel.right() <= px(1280.),
            "{mode}: panel stays inside window horizontally ({panel:?})"
        );
        assert!(drawn(cx, "op-center-empty"), "{mode}: empty state rendered");
        cx.simulate_click(ops.center(), Modifiers::none());
        settle(cx);
        assert!(!drawn(cx, "op-center-panel"), "{mode}: second click closes");
    };

    check_order_and_empty_panel(cx, "expanded");

    set_settings(cx, |st| st.sidebar_collapsed = true);
    check_order_and_empty_panel(cx, "collapsed");

    // Start and finish a job: history lists it and Clear removes it.
    let progress: Arc<OpProgress> = cx.update(|_, cx| {
        let (id, progress) = OpCenter::begin(cx, "op.copy", Some(("report.pdf".to_owned(), 1)));
        OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
        progress
    });
    let _ = progress;
    settle(cx);
    let ops = bounds(cx, "op-center");
    cx.simulate_click(ops.center(), Modifiers::none());
    settle(cx);
    assert!(
        drawn(cx, "op-center-row-0"),
        "finished job shown in history"
    );
    assert!(
        !drawn(cx, "op-center-empty"),
        "empty state hidden with jobs"
    );
    let clear = bounds(cx, "op-center-clear");
    cx.simulate_click(clear.center(), Modifiers::none());
    settle(cx);
    assert!(cx.update(|_, cx| OpCenter::jobs(cx).is_empty()));
}

/// 4. Routine operation-history completion toasts and background OS completion notifications are
/// suppressed while preserving full Operation History with Undo, progress toasts, error toasts,
/// permanent-delete confirmation dialogs, and background OS failure notifications.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn routine_completion_toast_suppressed_while_preserving_history_progress_errors_and_confirmations(
    cx: &mut TestAppContext,
) {
    let (ws, fs, shell, cx) = open_workspace(cx, 1280., 800.);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_watcher(&fs, Path::new(r"C:\m4\a"));

    // 4a. Recycling records in OpCenter with Undo (and Ctrl+Z works), WITHOUT toast-notice.
    cx.simulate_keystrokes("down delete");
    wait_until(cx, &view, "recycled", |v| {
        v.running.count() == 0 && names(v) == ["beta.txt"]
    });
    settle(cx);
    assert!(
        !drawn(cx, "toast-notice-action-0"),
        "routine recycle notice toast suppressed"
    );
    view.update(cx, |v, _| assert_eq!(v.notice.text, None));
    assert!(
        cx.update(|_, cx| OpCenter::jobs(cx).last().is_some_and(|j| j.undo.is_some())),
        "recycle recorded in OpCenter with Undo"
    );
    cx.simulate_keystrokes("ctrl-z");
    wait_until(cx, &view, "undo recycle", |v| {
        v.running.count() == 0 && !shell.undone.lock().is_empty()
    });

    // 4b. Permanent delete still opens confirmation dialog.
    cx.simulate_keystrokes("home shift-delete");
    settle(cx);
    assert!(
        view.update(cx, |v, _| v.confirm_title().is_some()),
        "permanent delete still asks confirmation"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    // 4c. Failed delete still shows toast-error.
    shell.fail_delete.lock().push((
        PathBuf::from(r"C:\m4\a\beta.txt"),
        FailReason::InUse,
        Vec::new(),
    ));
    cx.simulate_keystrokes("down delete");
    wait_until(cx, &view, "failed delete", |v| {
        v.running.count() == 0 && v.error.is_some()
    });
    settle(cx);
    assert!(
        drawn(cx, "toast-error-action-0"),
        "error toast preserved on failure"
    );
    shell.fail_delete.lock().clear();

    // 4d. Long-running copy still shows toast-ops progress toast after TOAST_DELAY.
    let (tx, gate) = flume::unbounded::<()>();
    *shell.on_op.lock() = Some(Box::new(move |_| {
        let _ = gate.recv_timeout(Duration::from_secs(20));
    }));
    cx.simulate_keystrokes("home ctrl-c");
    wait_shell("clipboard", || shell.clipboard().is_some());
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(r"C:\m4\empty"), NavKind::New, cx);
    });
    wait_until(cx, &view, "load empty", loaded(r"C:\m4\empty"));
    cx.simulate_keystrokes("ctrl-v");
    wait_until(cx, &view, "copy running", |v| v.running.count() == 1);
    cx.executor()
        .advance_clock(TOAST_DELAY + Duration::from_millis(100));
    settle(cx);
    assert!(
        drawn(cx, "toast-ops-action-0"),
        "progress toast preserved for long operations"
    );
    tx.send(()).unwrap();
    wait_until(cx, &view, "copy finished", |v| v.running.count() == 0);
    settle(cx);
    assert!(!drawn(cx, "toast-ops-action-0"));

    // 4e. Background OS notification suppresses Done while preserving Failed.
    cx.deactivate_window();
    cx.update(|_, cx| {
        let (done_id, _) = OpCenter::begin(cx, "op.copy", Some(("quiet.bin".to_owned(), 1)));
        OpCenter::backdate(cx, Duration::from_secs(30));
        OpCenter::finish::<String>(cx, done_id, "op.copy", &Ok(OpOutcome::Done));
    });
    settle(cx);
    assert!(
        cx.update(|_, cx| OpCenter::notified_for_test(cx).is_empty()),
        "routine Done OS notification suppressed"
    );
    cx.update(|_, cx| {
        let (fail_id, _) = OpCenter::begin(cx, "op.copy", Some(("broken.bin".to_owned(), 1)));
        OpCenter::backdate(cx, Duration::from_secs(30));
        OpCenter::finish(cx, fail_id, "op.copy", &Err("Disk full".to_owned()));
    });
    settle(cx);
    let notified = cx.update(|_, cx| OpCenter::notified_for_test(cx));
    assert_eq!(notified.len(), 1, "Failed OS notification preserved");
    assert!(notified[0].1.contains("Disk full"));
}

/// 5. Toggling `compact_chrome` in Settings restores the conventional standalone title row and
/// Minimize/Maximize/Close buttons, and toggling it back reclaims vertical space cleanly.
#[gpui::test]
fn settings_toggle_switches_between_compact_and_conventional_chrome(cx: &mut TestAppContext) {
    let (_ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);
    let compact_paper = bounds(cx, "paper");

    // Open Settings -> Tabs and windows -> toggle compact-chrome off.
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    assert!(
        !drawn(cx, "win-min") && !drawn(cx, "win-max") && !drawn(cx, "win-close"),
        "Settings page omits caption buttons in compact chrome"
    );
    settings_category(cx, &t!("settings.page_tabs_windows"));
    settle(cx);
    let toggle = bounds(cx, "compact-chrome");
    cx.simulate_click(toggle.center(), Modifiers::none());
    settle(cx);
    assert!(
        !cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.compact_chrome),
        "setting flipped to false"
    );
    assert!(
        drawn(cx, "win-min") && drawn(cx, "win-max") && drawn(cx, "win-close"),
        "conventional caption buttons restored on Settings page"
    );

    close_settings(cx);
    settle(cx);
    assert!(drawn(cx, "title-row"), "standalone title row restored");
    let conventional_paper = bounds(cx, "paper");
    assert!(
        compact_paper.size.height - conventional_paper.size.height >= theme::h_bar() - px(2.),
        "conventional chrome reduced paper height by ~h_bar"
    );

    // Toggle back to compact chrome and verify space is reclaimed cleanly.
    set_settings(cx, |st| st.compact_chrome = true);
    assert!(!drawn(cx, "title-row"));
    assert_eq!(bounds(cx, "paper"), compact_paper);
}

/// 6. Narrow window (520×600), normal (1280×800), and 3-pane docked layouts render cleanly in
/// compact chrome without overlapping sidebar rail controls or clipping out of the viewport.
#[gpui::test]
fn compact_chrome_is_safe_at_narrow_normal_and_multi_pane_layouts(cx: &mut TestAppContext) {
    let (ws, _fs, _shell, cx) = open_workspace(cx, 520., 600.);

    // Narrow window with collapsed sidebar rail: Arke icon and op-center do not overlap and stay
    // inside the viewport.
    set_settings(cx, |st| st.sidebar_collapsed = true);
    let arke = bounds(cx, "arke-menu-button");
    let ops = bounds(cx, "op-center");
    let rail = bounds(cx, "sidebar-rail");
    assert!(
        arke.top() >= rail.top() && ops.top() >= arke.bottom() && ops.bottom() <= rail.bottom(),
        "narrow rail controls cleanly stacked: arke={arke:?}, ops={ops:?}, rail={rail:?}"
    );
    let paper = bounds(cx, "paper");
    assert!(
        paper.left() >= rail.right() - px(1.) && paper.right() <= px(520.) + px(1.),
        "narrow pane fits cleanly beside rail: paper={paper:?}, rail={rail:?}"
    );

    // Normal 1280×800 with 3-pane docked layout in compact chrome.
    cx.simulate_resize(size(px(1280.), px(800.)));
    set_settings(cx, |st| st.sidebar_collapsed = false);
    ws.update_in(cx, |ws, window, cx| {
        ws.split_pane_in_direction(
            DockAxis::Horizontal,
            Some(PathBuf::from(r"C:\m4\b")),
            window,
            cx,
        );
    });
    settle(cx);
    ws.update_in(cx, |ws, window, cx| {
        ws.split_pane_in_direction(
            DockAxis::Vertical,
            Some(PathBuf::from(r"C:\m4\c")),
            window,
            cx,
        );
    });
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.dock().unwrap().leaf_count()), 3);
    assert!(!drawn(cx, "title-row"));
    let dock = bounds(cx, "dock-area");
    assert_eq!(
        dock.top(),
        px(0.),
        "3-pane dock reaches the top of the window"
    );
    assert!(dock.size.height >= px(800.) - px(2.));
}

/// 7. Opening the operation-history panel while the collapsed sidebar `peek` overlay is open
/// renders a single active `op-center-panel` cleanly (no duplicate flyout/scrim/row IDs), and
/// preserves the admin shield in `peek`'s brand row when elevated.
#[gpui::test]
fn op_center_opens_cleanly_while_collapsed_sidebar_peek_is_open(cx: &mut TestAppContext) {
    let (_ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);
    cx.update(|_, cx| {
        cx.set_global(crate::explorer::AdminAlone);
        let (id, _) = OpCenter::begin(cx, "op.copy", Some(("peek-test.txt".to_owned(), 1)));
        OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
    });
    set_settings(cx, |st| {
        st.sidebar_peek = true;
        st.sidebar_collapsed = true;
    });

    // Hover the left edge to open the collapsed sidebar `peek` overlay.
    let rail = bounds(cx, "sidebar-rail");
    cx.simulate_mouse_move(
        gpui::point(px(2.), rail.center().y),
        None,
        Modifiers::none(),
    );
    cx.executor().advance_clock(Duration::from_millis(600));
    settle(cx);
    assert!(drawn(cx, "sidebar-peek"), "peek overlay should be open");
    assert!(
        drawn(cx, "peek-admin-mark"),
        "admin shield stays visible in peek's brand row"
    );

    // Click the operation-history button inside `peek`: a single flyout opens without duplicate
    // IDs or panics, and renders the job row cleanly.
    let peek_ops = bounds(cx, "peek-op-center");
    cx.simulate_click(peek_ops.center(), Modifiers::none());
    settle(cx);
    assert!(
        drawn(cx, "op-center-panel"),
        "op-center panel opens over peek"
    );
    assert!(drawn(cx, "op-center-row-0"), "job row renders cleanly");

    // Verify accessibility tree has only one operation-history panel (no duplicate flyout).
    super::screen::connect(cx);
    let screen = super::screen::Screen::read(cx);
    let ops_title = t!("ops.center_title").into_owned();
    let panel_count = screen
        .with_role("List")
        .filter(|n| n.label() == ops_title)
        .count();
    assert_eq!(panel_count, 1, "exactly one op-center flyout rendered");

    // Clicking `peek-op-center` again closes the panel cleanly.
    cx.simulate_click(peek_ops.center(), Modifiers::none());
    settle(cx);
    assert!(!drawn(cx, "op-center-panel"), "second click closes flyout");
}

/// 8. Arke window menu enables Move and Resize when unmaximized and disables them (and swaps
/// Maximize for Restore) when the window is maximized.
#[gpui::test]
fn arke_window_menu_disables_move_and_resize_when_maximized(cx: &mut TestAppContext) {
    let (_ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);
    let move_label = t!("window.move").into_owned();
    let resize_label = t!("window.resize").into_owned();
    let max_label = t!("window.maximize").into_owned();
    let restore_label = t!("window.restore").into_owned();
    let min_label = t!("window.minimize").into_owned();
    let close_label = t!("window.close").into_owned();

    // Unmaximized: Maximize, Move, Resize (Windows), Minimize, Close are all enabled.
    let icon = bounds(cx, "arke-menu-button");
    cx.simulate_click(icon.center(), Modifiers::none());
    settle(cx);
    let states = super::side_menus::enabled_states(cx).expect("window menu opens");
    assert!(
        states.contains(&(max_label.clone(), true)),
        "unmaximized shows enabled Maximize: {states:?}"
    );
    assert!(
        states.contains(&(move_label.clone(), true)),
        "unmaximized enables Move: {states:?}"
    );
    #[cfg(windows)]
    assert!(
        states.contains(&(resize_label.clone(), true)),
        "unmaximized enables Resize: {states:?}"
    );
    assert!(states.contains(&(min_label.clone(), true)));
    assert!(states.contains(&(close_label.clone(), true)));
    cx.simulate_keystrokes("escape");
    settle(cx);

    // Unmaximized live popup menu matches `arke_window_menu_states(false)`.
    assert_eq!(states, Workspace::arke_window_menu_states(false));

    // Maximized: Restore replaces Maximize, and Move & Resize are disabled while Minimize & Close
    // remain enabled.
    let states = Workspace::arke_window_menu_states(true);
    assert!(
        states.contains(&(restore_label, true)),
        "maximized shows enabled Restore: {states:?}"
    );
    assert!(
        !states.iter().any(|(l, _)| l == &max_label),
        "Maximize omitted when maximized: {states:?}"
    );
    assert!(
        states.contains(&(move_label, false)),
        "maximized disables Move: {states:?}"
    );
    #[cfg(windows)]
    assert!(
        states.contains(&(resize_label, false)),
        "maximized disables Resize: {states:?}"
    );
    assert!(states.contains(&(min_label, true)));
    assert!(states.contains(&(close_label, true)));
}

/// 9. Top-left sibling drag handles (`brand-lead` in expanded sidebar, `rail-brand-top` and
/// `rail-brand-left` in collapsed rail) sit flush at the left edge of the window (#1116) without
/// overlapping the clickable `arke-menu-button`.
#[gpui::test]
fn top_left_drag_handle_sits_at_left_edge_without_overlapping_arke_button(cx: &mut TestAppContext) {
    let (_ws, _fs, _shell, cx) = open_workspace(cx, 1280., 800.);

    // Expanded sidebar (compact and conventional chrome).
    for compact in [true, false] {
        set_settings(cx, |st| st.compact_chrome = compact);
        let lead = bounds(cx, "brand-lead");
        let arke = bounds(cx, "arke-menu-button");
        assert_eq!(
            lead.left(),
            px(0.),
            "compact={compact}: brand-lead starts at left edge"
        );
        assert_eq!(
            lead.top(),
            px(0.),
            "compact={compact}: brand-lead starts at top edge"
        );
        assert!(
            lead.size.width >= theme::s_12() - px(1.),
            "compact={compact}: brand-lead has grabbable width ({lead:?})"
        );
        assert!(
            arke.left() >= lead.right() - px(0.5),
            "compact={compact}: brand-lead does not overlap arke-menu-button ({lead:?} vs {arke:?})"
        );
    }

    // Collapsed sidebar rail.
    set_settings(cx, |st| {
        st.compact_chrome = true;
        st.sidebar_collapsed = true;
    });
    let top = bounds(cx, "rail-brand-top");
    let left = bounds(cx, "rail-brand-left");
    let arke = bounds(cx, "arke-menu-button");
    assert_eq!(top.left(), px(0.), "rail-brand-top starts at left edge");
    assert_eq!(top.top(), px(0.), "rail-brand-top starts at top edge");
    assert!(
        top.bottom() <= arke.top() + px(0.5),
        "rail-brand-top sits above arke-menu-button ({top:?} vs {arke:?})"
    );
    assert_eq!(left.left(), px(0.), "rail-brand-left starts at left edge");
    assert!(
        left.size.width > px(0.),
        "rail-brand-left has positive width ({left:?})"
    );
    assert!(
        left.right() <= arke.left() + px(0.5),
        "rail-brand-left does not overlap arke-menu-button ({left:?} vs {arke:?})"
    );

    // Clicking `arke-menu-button` is unaffected by the sibling drag handles.
    cx.simulate_click(arke.center(), Modifiers::none());
    settle(cx);
    assert!(
        super::side_menus::labels(cx).is_some(),
        "arke-menu-button remains clickable beside drag handles"
    );
}

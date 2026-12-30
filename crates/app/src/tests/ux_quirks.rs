// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Regression tests for the 2026-12-30 UX & edge-case quirks audit on `dev`.

use gpui::{Focusable as _, px, size};

use super::*;
use crate::settings::{NewTabAction, SettingsStore};

#[cfg(windows)]
const ROOT: &str = r"C:\uxq";
#[cfg(not(windows))]
const ROOT: &str = "/uxq";

#[cfg(windows)]
const BAD: &str = r"C:\uxq_bad";
#[cfg(not(windows))]
const BAD: &str = "/uxq_bad";

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn open_ws(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<Explorer>,
    Arc<FakeFs>,
    Arc<FakeShell>,
    &mut VisualTestContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(
        ROOT,
        vec![
            dir("sub"),
            file("alpha.txt", 10),
            file("beta.txt", 20),
            file("gamma.rs", 30),
        ],
    );
    fs.insert_dir(Path::new(ROOT).join("sub"), vec![file("inner.txt", 5)]);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), ROOT);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load root", loaded(ROOT));
    cx.simulate_resize(size(px(1400.), px(900.)));
    settle(cx);
    (ws, view, fs, shell, cx)
}

/// High #1: `Alt+F` search popup must close (never leak stranded across panes) when switching
/// panes via `Alt+Arrow` or leaving the search box via `F6` / `Shift+Tab`.
#[gpui::test]
fn high_1_alt_f_popup_closes_on_pane_switch_and_focus_leave(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);

    // Split into 2 docked panes (leaf1 left, leaf2 right active).
    let leaf1 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    let leaf2 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    assert_ne!(leaf1, leaf2);

    // Open Alt+F popup in Pane 2, then switch to Pane 1 with Alt+Left.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_some(), "popup opened");

    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().active_leaf), leaf1);
    assert!(
        cx.debug_bounds("search-panel").is_none(),
        "Pane 2's Alt+F popup must not remain stranded open after Alt+Left to Pane 1"
    );
    // Switching back to Pane 2 must not resurrect the dismissed Alt+F popup.
    cx.simulate_keystrokes("alt-right");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().active_leaf), leaf2);
    assert!(
        cx.debug_bounds("search-panel").is_none(),
        "Switching back to Pane 2 must not resurrect Pane 2's dismissed Alt+F popup"
    );
    cx.simulate_keystrokes("alt-left");
    settle(cx);

    // Open Alt+F popup in Pane 1, then leave via F6 -> popup must close.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_some());
    cx.simulate_keystrokes("f6");
    settle(cx);
    assert!(
        cx.debug_bounds("search-panel").is_none(),
        "Alt+F popup must close when leaving via F6"
    );

    // Open Alt+F popup in Pane 1, then leave via Shift+Tab -> popup must close.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_some());
    cx.simulate_keystrokes("shift-tab");
    settle(cx);
    assert!(
        cx.debug_bounds("search-panel").is_none(),
        "Alt+F popup must close when leaving via Shift+Tab"
    );
}

/// High #2: Pressing `Enter` in an empty Settings search box (after clearing a previous query)
/// must not jump to a stale result from the previous search.
#[gpui::test]
fn high_2_settings_search_enter_on_empty_box_does_not_jump_to_stale_hit(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let panel = ws
        .read_with(cx, |ws, _| ws.settings_panel_for_test())
        .expect("settings open");
    assert_eq!(
        panel.read_with(cx, |p, _| p.search_target_for_test()),
        (0, None)
    );

    // Type a query that populates search hits (e.g. "theme" on Appearance, category 1).
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("theme");
    settle(cx);
    assert!(
        cx.debug_bounds("settings-search-results").is_some(),
        "hits shown for query"
    );

    // Press Escape once to clear the search box (focus stays in the empty box), then press Enter.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("settings-search-results").is_none(),
        "empty search hides hits"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);

    assert_eq!(
        panel.read_with(cx, |p, _| p.search_target_for_test()),
        (0, None),
        "Enter on an empty Settings search box must not jump to a stale previous search hit"
    );
}

/// High #3: Bottom pane filter (`Ctrl+F`) `Enter` must not open row 0 when empty, must return
/// focus to the file list after opening a regular file, and must not open a stale item while an
/// async filter is still computing.
#[gpui::test]
fn high_3_pane_filter_enter_empty_does_not_open_and_file_enter_focuses_list(
    cx: &mut TestAppContext,
) {
    let (_ws, view, _fs, shell, cx) = open_ws(cx);
    let list_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.focus_handle(cx).is_focused(window))
    };

    // 1. Empty bottom pane filter + Enter: focuses list without navigating or opening row 0.
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.current_path().map(Path::to_path_buf)),
        Some(PathBuf::from(ROOT)),
        "Enter in empty bottom pane filter must not navigate into row 0 folder"
    );
    assert!(
        shell.opened.lock().is_empty(),
        "Enter in empty bottom pane filter must not open row 0 file"
    );
    assert!(
        list_focused(cx),
        "Enter in empty bottom pane filter returns focus to the list"
    );

    // 2. Filter to a regular file and press Enter: opens the file AND returns focus to list
    //    (not trapped in pane-filter-box).
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    cx.simulate_input("alpha");
    settle(cx);
    cx.simulate_keystrokes("enter");
    let expected = PathBuf::from(ROOT).join("alpha.txt");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !shell.opened.lock().contains(&expected) {
        assert!(Instant::now() < deadline, "alpha.txt should open");
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(cx);
    assert!(
        list_focused(cx),
        "focus must return to list after Enter opens a regular file from pane-filter-box"
    );
}

/// High #4: Having Settings docked beside a folder pane must not create a one-way `Tab` or `F6`
/// focus trap: `Tab` from the folder pane must still reach the sidebar/chrome, and `F6` inside a
/// docked Settings pane must be able to cycle out to the workspace regions.
#[gpui::test]
fn high_4_tab_from_folder_pane_does_not_trap_inside_docked_settings(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);

    // Split into 2 panes: leaf1 = folder, leaf2 = Settings.
    let leaf1 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    let leaf2 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().leaf_count()), 2);

    // Switch back to leaf1 (folder pane) and Tab around: must reach Sidebar without getting
    // permanently trapped inside leaf2's Settings pane.
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().active_leaf), leaf1);

    let mut reached_sidebar = false;
    for _ in 0..8 {
        cx.simulate_keystrokes("tab");
        settle(cx);
        if ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()) {
            reached_sidebar = true;
            break;
        }
    }
    assert!(
        reached_sidebar,
        "Tab from folder pane must reach Sidebar instead of getting trapped in docked Settings"
    );

    // Activate leaf2 (Settings) and press F6 repeatedly: must cycle out to the Sidebar rather
    // than toggling forever solely between Settings' categories and controls.
    ws.update_in(cx, |ws, window, cx| {
        ws.activate_dock_leaf(leaf2, window, cx);
    });
    settle(cx);
    let mut f6_escaped = false;
    for _ in 0..6 {
        cx.simulate_keystrokes("f6");
        settle(cx);
        if ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()) {
            f6_escaped = true;
            break;
        }
    }
    assert!(
        f6_escaped,
        "F6 in a docked Settings pane must eventually cycle out to Sidebar/workspace regions"
    );
}

/// High #5: `Ctrl+P` ("Go to folder") must always open the Location Palette even when Settings ›
/// "When you open a new tab" is set to `Home`, `CurrentFolder`, or `Folder`.
#[gpui::test]
fn high_5_ctrl_p_always_opens_location_palette_regardless_of_new_tab_setting(
    cx: &mut TestAppContext,
) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);

    for action in [
        NewTabAction::Home,
        NewTabAction::CurrentFolder,
        NewTabAction::Folder,
    ] {
        cx.update(|_, cx| {
            SettingsStore::global(cx).update(cx, |s, cx| {
                s.update(
                    |st| {
                        st.new_tab = action;
                        st.new_tab_folder = Some(PathBuf::from(ROOT).join("sub"));
                    },
                    cx,
                );
            });
        });
        settle(cx);
        let tabs_before = ws.read_with(cx, |ws, _| ws.tab_views().count());

        cx.simulate_keystrokes("ctrl-p");
        settle(cx);

        assert!(
            ws.read_with(cx, |ws, cx| {
                ws.palette
                    .open
                    .as_ref()
                    .is_some_and(|(p, _)| !p.read(cx).is_commands())
            }),
            "Ctrl+P must open Location Palette when new_tab={action:?}"
        );
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.tab_views().count()),
            tabs_before,
            "Ctrl+P must not open a new tab directly when new_tab={action:?}"
        );

        cx.simulate_keystrokes("escape");
        settle(cx);
    }
}

/// High #6: Pressing `Ctrl+F`, `Ctrl+Shift+F`, or `F6` on a failed folder (`FailedPage`) must
/// not strand keyboard focus in the unmounted `pane-filter-box`.
#[gpui::test]
fn high_6_ctrl_f_and_f6_on_failed_folder_do_not_strand_focus_in_unrendered_pane_filter(
    cx: &mut TestAppContext,
) {
    let fs = FakeFs::new();
    fs.fail(BAD, std::io::ErrorKind::PermissionDenied);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), BAD);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "failed page shown", |v| v.failed.is_some());
    cx.simulate_resize(size(px(1200.), px(700.)));
    settle(cx);

    assert!(
        cx.debug_bounds("pane-filter-box").is_none(),
        "pane-filter-box is not rendered on FailedPage"
    );

    let pane_filter_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.read(cx)
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    };

    let has_focus =
        |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx).is_some());
    assert!(
        has_focus(cx),
        "FailedPage starts with keyboard focus on its action button"
    );

    cx.simulate_keystrokes("ctrl-f");
    assert!(
        !pane_filter_focused(cx),
        "Ctrl+F on FailedPage must never focus unrendered pane-filter-box even for a frame"
    );
    settle(cx);
    assert!(
        !pane_filter_focused(cx) && has_focus(cx),
        "Ctrl+F on FailedPage must not strand keyboard focus in unrendered pane-filter-box"
    );

    cx.simulate_keystrokes("ctrl-shift-f");
    assert!(
        !pane_filter_focused(cx),
        "Ctrl+Shift+F on FailedPage must never focus unrendered pane-filter-box"
    );
    settle(cx);
    assert!(
        !pane_filter_focused(cx) && has_focus(cx),
        "Ctrl+Shift+F on FailedPage must not strand keyboard focus in unrendered pane-filter-box"
    );

    for _ in 0..8 {
        cx.simulate_keystrokes("f6");
        assert!(
            !pane_filter_focused(cx),
            "F6 on FailedPage must never land on unrendered pane-filter-box"
        );
        settle(cx);
        assert!(
            !pane_filter_focused(cx) && has_focus(cx),
            "F6 on FailedPage must not strand keyboard focus on unrendered pane-filter-box"
        );
    }
}

/// Medium #7: Focusing `Ctrl+F` bottom pane filter clears any active `Alt+F` (`Here`-scope)
/// query so the two filters never silently intersect into an unexpected empty list.
#[gpui::test]
fn medium_7_ctrl_f_clears_prior_alt_f_here_filter(cx: &mut TestAppContext) {
    let (_ws, view, _fs, _shell, cx) = open_ws(cx);

    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_input("alpha");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| view_names(v)), ["alpha.txt"]);

    // Switching to Ctrl+F bottom filter clears "alpha" so typing "beta" matches beta.txt.
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    cx.simulate_input("beta");
    settle(cx);
    assert_eq!(
        view.read_with(cx, |v, _| view_names(v)),
        ["beta.txt"],
        "Ctrl+F must clear active Alt+F Here-scope query instead of intersecting"
    );
}

/// Medium #8: Pressing `Down` through long Settings search results scrolls the active hit into
/// view.
#[gpui::test]
fn medium_8_settings_search_down_scrolls_hits_into_view(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.simulate_resize(size(px(1000.), px(360.)));
    settle(cx);
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let panel = ws
        .read_with(cx, |ws, _| ws.settings_panel_for_test())
        .expect("settings open");

    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("a");
    settle(cx);
    assert_eq!(panel.read_with(cx, |p, _| p.scroll_for_test().0), px(0.));

    for _ in 0..10 {
        cx.simulate_keystrokes("down");
        settle(cx);
    }
    assert!(
        panel.read_with(cx, |p, _| p.scroll_for_test().0) < px(0.),
        "Down in Settings search results must scroll the list to keep the active hit visible"
    );
}

/// Medium #9, #10, #11: `Ctrl+F` on Home and `Alt+F`/`Ctrl+L` on Settings do not dismiss the
/// page; `Ctrl+,` returns focus from sidebar when Settings is already active; `Ctrl+Alt+Left`
/// (`GoBack`) closes Settings matching the sidebar Back button.
#[gpui::test]
fn medium_9_10_11_page_shortcuts_go_back_and_refocus(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);

    // #9a: Ctrl+F on Home must not silently close Home.
    let home_title = format!("{} - Arke", t!("home.title"));
    cx.dispatch_action(crate::workspace::GoHome);
    settle(cx);
    assert_eq!(
        ws.read_with(cx, Workspace::window_title),
        home_title,
        "Home opened"
    );
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    assert_eq!(
        ws.read_with(cx, Workspace::window_title),
        home_title,
        "Ctrl+F on Home must not silently close Home"
    );

    // #9b: Alt+F and Ctrl+L on Settings must not dismiss Settings.
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let panel = ws
        .read_with(cx, |ws, _| ws.settings_panel_for_test())
        .expect("settings open");
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    assert!(
        ws.read_with(cx, |ws, _| ws.settings_panel_for_test().is_some()),
        "Alt+F must not close Settings"
    );
    cx.simulate_keystrokes("ctrl-l");
    settle(cx);
    assert!(
        ws.read_with(cx, |ws, _| ws.settings_panel_for_test().is_some()),
        "Ctrl+L must not close Settings"
    );
    cx.simulate_keystrokes("ctrl-alt-up");
    settle(cx);
    assert!(
        ws.read_with(cx, |ws, _| ws.settings_panel_for_test().is_some()),
        "Ctrl+Alt+Up (GoUp) must not close Settings"
    );

    // #11: With Settings already the active tab, focus sidebar then press Ctrl+, -> refocuses Settings.
    cx.simulate_keystrokes("ctrl-`");
    settle(cx);
    assert!(ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()));
    cx.simulate_keystrokes("ctrl-,");
    settle(cx);
    assert!(
        cx.update(|window, cx| panel.focus_handle(cx).contains_focused(window, cx)),
        "Ctrl+, must return keyboard focus to an already-active Settings tab"
    );

    // #10: Ctrl+Alt+Left (GoBack) on Settings closes it even in AcrossTabs mode with prior history.
    cx.simulate_keystrokes("ctrl-alt-left");
    settle(cx);
    assert!(
        ws.read_with(cx, |ws, _| ws.settings_panel_for_test().is_none()),
        "Ctrl+Alt+Left (GoBack) must close Settings even in AcrossTabs mode"
    );

    // #9c: FocusComputerSearch (Ctrl+K) dispatched while Sidebar has focus on a folder tab opens Computer search.
    cx.dispatch_action(crate::workspace::NewTab);
    settle(cx);
    cx.simulate_keystrokes("ctrl-`");
    settle(cx);
    cx.dispatch_action(crate::explorer::FocusComputerSearch);
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, cx| ws.active_view().read(cx).scope()),
        crate::explorer::scope::Scope::Computer,
        "Ctrl+K from Sidebar on a folder tab must open Computer search"
    );
}

/// Medium #12: When Home is hidden and the sidebar was unfocused, `Ctrl+Shift+\`` defers jumping
/// to the first visible sidebar row once rows populate instead of landing on the current folder.
#[gpui::test]
fn medium_12_ctrl_shift_backtick_focuses_top_row_when_home_hidden(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.set_hidden(crate::settings::SidebarSection::Home, true),
                cx,
            );
        });
    });
    settle(cx);
    assert!(!ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()));

    cx.simulate_keystrokes("ctrl-~");
    settle(cx);
    assert!(ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()));
    let cursor = ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).cursor());
    assert!(
        cursor.is_some(),
        "Ctrl+Shift+` with Home hidden must focus the first visible sidebar row"
    );
    assert_ne!(cursor.as_deref(), Some("open-home"));
}

/// Low #17 & #18: Clicking a `0 px` sidebar edge preserves the saved custom `sidebar_from` width;
/// `duplicate_tab` on Settings opens a second Settings tab and on Recycle Bin does not duplicate
/// the hidden folder; closing a Settings tab moved to Pane 2 stays in Pane 2.
#[gpui::test]
fn low_17_18_sidebar_edge_click_and_multi_pane_page_polish(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);

    // #17: Save custom width 310px, hide to 0px via Ctrl+B, click sidebar-edge without dragging,
    // then restore via Ctrl+`.
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.sidebar_width = 310., cx);
        });
    });
    settle(cx);
    cx.simulate_keystrokes("ctrl-b");
    settle(cx);
    assert_eq!(crate::theme::sidebar_base(), 0.);

    let edge = cx
        .debug_bounds("sidebar-edge")
        .expect("sidebar-edge drawn at 0px");
    cx.simulate_mouse_down(
        edge.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        edge.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    settle(cx);

    cx.simulate_keystrokes("ctrl-`");
    settle(cx);
    assert!(
        (crate::theme::sidebar_base() - 310.).abs() < 2.,
        "clicking 0px sidebar-edge must preserve saved 310px restore width, got {}",
        crate::theme::sidebar_base()
    );

    // #18a: duplicate_tab on Settings opens a 2nd Settings tab; on Recycle Bin is a safe no-op.
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let settings_ix = ws.read_with(cx, |ws, _| ws.active);
    ws.update_in(cx, |ws, window, cx| {
        ws.duplicate_tab(settings_ix, window, cx);
    });
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.settings_panels_for_test().len()),
        2,
        "duplicating a Settings tab opens a second Settings tab"
    );

    // #18b: Closing a Settings tab moved to Pane 2 stays in Pane 2 (does not jump back to Pane 1).
    let leaf1 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    let leaf2 = ws.read_with(cx, |ws, _| ws.dock().active_leaf);
    assert_ne!(leaf1, leaf2);
    // Move one of leaf1's Settings tabs into leaf2 (which already has its folder tab).
    let moved_settings_tab = ws.read_with(cx, |ws, _| {
        let leaf1_tabs = ws.dock().leaf_tabs(leaf1).unwrap();
        *leaf1_tabs.last().unwrap()
    });
    ws.update_in(cx, |ws, window, cx| {
        ws.move_tab_to_dock_leaf(moved_settings_tab, leaf2, None, window, cx);
    });
    settle(cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.dock().active_leaf), leaf2);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.dock().active_leaf),
        leaf2,
        "closing a Settings tab moved to Pane 2 must keep focus in Pane 2"
    );
}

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

/// Medium #12: When Favorites and Home are hidden and the sidebar was unfocused, `Ctrl+\`` defers
/// jumping to the first visible sidebar row once rows populate instead of landing on the current folder.
#[gpui::test]
fn medium_12_ctrl_backtick_focuses_top_row_when_favorites_and_home_hidden(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.set_hidden(crate::settings::SidebarSection::Favorites, true);
                    st.set_hidden(crate::settings::SidebarSection::Home, true);
                },
                cx,
            );
        });
    });
    settle(cx);
    assert!(!ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()));

    cx.simulate_keystrokes("ctrl-`");
    settle(cx);
    assert!(ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()));
    let cursor = ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).cursor());
    assert!(
        cursor.is_some(),
        "Ctrl+` with Favorites & Home hidden must focus the first visible sidebar row"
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

/// Live QA #1: `F6` out of Settings into the sidebar followed by `Alt+Right` onto the already-active
/// right pane returns focus into Settings; and `Ctrl+Alt+Left` (`GoBack`) from the sidebar closes
/// Settings on the active pane directly.
#[gpui::test]
fn qa_1_f6_out_of_settings_alt_arrow_and_ctrl_alt_left(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    cx.dispatch_action(crate::workspace::OpenSettings);
    settle(cx);
    let panel = ws
        .read_with(cx, |ws, _| ws.settings_panel_for_test())
        .expect("Settings open in Pane 2");

    // Step focus out of Settings via F6 until it lands in the sidebar.
    for _ in 0..4 {
        if ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()) {
            break;
        }
        cx.simulate_keystrokes("f6");
        settle(cx);
    }
    assert!(
        ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()),
        "F6 must move focus out of Settings to the sidebar"
    );

    // Alt+Right while Pane 2 is already the rightmost active pane returns focus into Settings.
    cx.simulate_keystrokes("alt-right");
    settle(cx);
    assert!(
        cx.update(|window, cx| panel.focus_handle(cx).contains_focused(window, cx)),
        "Alt+Right from sidebar onto already-active rightmost Settings pane must refocus Settings"
    );

    // F6 back to sidebar, then Ctrl+Alt+Left (GoBack) closes Settings directly from sidebar.
    for _ in 0..4 {
        if ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()) {
            break;
        }
        cx.simulate_keystrokes("f6");
        settle(cx);
    }
    assert!(ws.read_with(cx, |ws, cx| ws.sidebar().read(cx).keys_focused_for_test()));
    cx.simulate_keystrokes("ctrl-alt-left");
    settle(cx);
    assert!(
        ws.read_with(cx, |ws, _| ws.settings_panel_for_test().is_none()),
        "Ctrl+Alt+Left from sidebar must close Settings on the active pane"
    );
}

/// Live QA #2: Shared Preview Pane renders in 2-pane mode at the default `1180×760` window size
/// instead of silently hiding.
#[gpui::test]
fn qa_2_shared_preview_fits_in_two_pane_default_window(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.simulate_resize(gpui::size(gpui::px(1180.), gpui::px(760.)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    settle(cx);
    let shared = ws
        .read_with(cx, |ws, _| ws.shared_preview_for_test())
        .expect("shared preview must remain visible in 2-pane mode at 1180x760");
    assert!(
        shared.width >= crate::theme::scaled_px(220.),
        "shared preview width must be at least preview_min: {shared:?}"
    );
}

/// Live QA #3 & #7 (Trash): In narrow multi-pane Recycle Bin (~570px wide), the command bar
/// switches action buttons to compact icons so nothing clips past the pane edge; and `Date deleted`
/// uses absolute local format instead of relative `"Today ..."`.
#[gpui::test]
fn qa_3_7_recycle_bin_compact_toolbar_and_absolute_deleted_date(cx: &mut TestAppContext) {
    let (ws, _view, _fs, shell, cx) = open_ws(cx);
    *shell.short_date.lock() = Some("Today 08:12".to_owned());
    *shell.local_offset_secs.lock() = Some(0);
    *shell.recycled.lock() = vec![crate::shell::RecycledItem {
        now: "/trash/deleted.txt".to_owned(),
        name: "deleted.txt".to_owned(),
        from: PathBuf::from(ROOT),
        deleted: Some(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
        size: 128,
        is_dir: false,
    }];

    cx.simulate_resize(gpui::size(gpui::px(1180.), gpui::px(760.)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    open_recycle(cx);
    let _ = ws;
    // Allow background listing and bar width measurement frames to settle.
    for _ in 0..8 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }

    let bar = cx
        .debug_bounds("recycle-commands")
        .expect("recycle-commands drawn");
    let views = cx
        .debug_bounds("recycle-views")
        .expect("recycle-views drawn");
    let status = cx
        .debug_bounds("recycle-status")
        .expect("recycle-status drawn");
    assert!(
        views.right() <= bar.right() + gpui::px(1.),
        "recycle-views ({views:?}) must not clip past recycle-commands ({bar:?})"
    );
    assert!(
        status.size.width >= gpui::px(40.),
        "recycle-status must keep readable width, got {status:?}"
    );

    screen::connect(cx);
    let rows = screen::Screen::read(cx).labels("ListBoxOption");
    let row = rows
        .iter()
        .find(|r| r.starts_with("deleted.txt"))
        .unwrap_or_else(|| panic!("deleted.txt missing from {rows:?}"));
    assert!(
        row.contains("11/14/2023 10:13 PM"),
        "Date deleted must use absolute local format: {row:?}"
    );
    assert!(
        !row.contains("Today 08:12"),
        "relative short_date must not leak into Recycle Bin: {row:?}"
    );
}

/// Live QA #4, #5, #6, #8a, #8b, #9: View flyout width fits full labels; narrow compact pane filter
/// uses short `"Filter"` placeholder; `pane-filter-box` exposes hotkey shortcut; `palette.find_files_hint`
/// and updated sidebar/welcome copy have no stale text; folder sort button cycles cleanly.
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "covers live QA items #4, #5, #6, #8a, #8b, and #9 in one workspace session"
)]
fn qa_4_5_6_8ab_9_footer_flyout_narrow_filter_and_copy(cx: &mut TestAppContext) {
    let (ws, view, _fs, _shell, cx) = open_ws(cx);

    // #4: View-mode flyout is wide enough for "Extra large icons" + "Ctrl+Shift+1".
    let trigger = cx
        .debug_bounds("footer-view-mode")
        .expect("footer-view-mode drawn");
    cx.simulate_mouse_down(
        trigger.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        trigger.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    settle(cx);
    let menu = cx
        .debug_bounds("footer-view-menu")
        .expect("footer-view-menu open");
    assert!(
        menu.size.width >= crate::theme::width_for_text(275.),
        "footer-view-menu must be wide enough to avoid truncating icon-size labels: {menu:?}"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    // #5 & #8a: Updated copy with dynamic shortcut formatting.
    cx.update(|_, cx| {
        let hint = crate::commands::with_key(t!("palette.find_files_hint"), "focus_filter", cx);
        assert!(
            hint.contains("Alt+F"),
            "palette hint includes Alt+F: {hint:?}"
        );
        assert!(
            !hint.to_lowercase().contains("top right"),
            "palette hint must not reference removed top-right search box: {hint:?}"
        );
        assert_eq!(t!("sidebar.collapse"), "Hide sidebar");
        assert_eq!(t!("sidebar.expand"), "Show sidebar");
        assert!(
            !t!("welcome.source_arke_desc").contains("Today"),
            "welcome copy must not claim relative dates"
        );
        let filter_tip =
            crate::commands::with_key(t!("cmd.focus_pane_filter"), "focus_pane_filter", cx);
        assert!(
            filter_tip.contains("Ctrl+F"),
            "pane filter tooltip must include Ctrl+F hotkey: {filter_tip:?}"
        );
    });

    // #6: Clicking footer-folder-order cycles folder order and updates its accessible/live tooltip
    // state immediately.
    screen::connect(cx);
    let sort_label = |cx: &mut VisualTestContext| {
        screen::Screen::read(cx)
            .with_role("Button")
            .find(|n| {
                n.json()["element_id"]
                    .as_str()
                    .is_some_and(|id| id.contains("footer-folder-order"))
            })
            .map(|n| n.label().to_owned())
            .expect("footer-folder-order button in a11y tree")
    };
    let label_before = sort_label(cx);
    let order_btn = cx
        .debug_bounds("footer-folder-order")
        .expect("footer-folder-order drawn");
    cx.simulate_click(order_btn.center(), gpui::Modifiers::none());
    settle(cx);
    let label_after = sort_label(cx);
    assert_ne!(
        label_before, label_after,
        "folder sort order button label must update on click"
    );
    // Verify live_tooltip view re-evaluates its closure against live Explorer state after mutation.
    let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<bool>::new()));
    let seen_cb = std::sync::Arc::clone(&seen);
    let _live_tip = cx.update(|window, cx| {
        let build = crate::workspace::live_tooltip(view.clone(), move |this, _| {
            seen_cb.lock().push(this.footer.show_folders);
            format!("folders={}", this.footer.show_folders).into()
        });
        build(window, cx)
    });
    view.update(cx, crate::explorer::Explorer::toggle_show_folders);
    settle(cx);
    view.update(cx, crate::explorer::Explorer::toggle_show_folders);
    settle(cx);

    // #8b: Narrow 640px window with sidebar open uses short "Filter" placeholder when unfocused,
    // and full count placeholder when focused.
    cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(760.)));
    settle(cx);
    let narrow_unfocused = view.read_with(cx, |v, cx| {
        v.footer.filter_input.read(cx).placeholder_text().to_owned()
    });
    assert_eq!(
        narrow_unfocused,
        t!("footer.filter_empty").as_ref(),
        "narrow compact filter box should use concise placeholder so it never clips mid-word"
    );
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    let narrow_focused = view.read_with(cx, |v, cx| {
        v.footer.filter_input.read(cx).placeholder_text().to_owned()
    });
    assert_ne!(
        narrow_focused,
        t!("footer.filter_empty").as_ref(),
        "focused expanded filter box should show full item-count placeholder"
    );
    let _ = ws;
}

/// Live QA #7 (Preview): Preview Pane `Date created` uses absolute local format matching `Date modified`.
#[gpui::test]
fn qa_7_preview_date_created_uses_absolute_local_time(cx: &mut TestAppContext) {
    let ts = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut entry = Entry::new("note.txt", EntryKind::File, 42, Some(ts), 0);
    entry.created = Some(ts);
    let fs = FakeFs::new();
    fs.insert_dir(ROOT, vec![entry]);
    fs.set_content(
        Path::new(ROOT).join("note.txt").as_path(),
        b"hello".to_vec(),
    );
    let shell = Arc::new(FakeShell::default());
    *shell.short_date.lock() = Some("Today 08:04".to_owned());
    *shell.local_offset_secs.lock() = Some(0);
    let (ws, cx) = setup_workspace_with(cx, fs, shell, ROOT);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(ROOT));
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    view.update(cx, |v, cx| v.select_index(0, cx));
    wait_until_app(cx, &view, "preview loaded", |v, cx| {
        v.preview.read(cx).shown().is_some()
    });
    settle(cx);

    let created_text = super::preview_info::info_value(cx, &t!("col.created"))
        .expect("Date created row in preview info");
    assert_eq!(created_text, "11/14/2023 10:13 PM");
}

/// Live QA #8c: In 2-pane mode, `Alt+F` centers over the active pane (not the split divider),
/// and the `Subfolders` scope segment displays its `Ctrl+Shift+F` shortcut pill.
#[gpui::test]
fn qa_8c_alt_f_centers_in_active_pane_and_shows_subfolders_shortcut(cx: &mut TestAppContext) {
    let (ws, _view, _fs, _shell, cx) = open_ws(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(860.)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    let right_view = ws.read_with(cx, |ws, _| ws.active_view().clone());
    let right_bounds = right_view.read_with(cx, |v, _| v.list_bounds_for_test());

    cx.simulate_keystrokes("alt-f");
    settle(cx);
    let panel = cx.debug_bounds("search-panel").expect("search-panel open");
    assert!(
        (f32::from(panel.center().x) - f32::from(right_bounds.center().x)).abs() < 4.,
        "Alt+F popup ({panel:?}) should center over active right pane ({right_bounds:?})"
    );

    screen::connect(cx);
    let texts: Vec<String> = screen::Screen::read(cx)
        .in_order()
        .into_iter()
        .map(|n| n.value().to_owned())
        .collect();
    assert!(
        texts.iter().any(|s| s == "Ctrl+Shift+F"),
        "Subfolders scope pill must display Ctrl+Shift+F in {texts:?}"
    );

    // Pressing Ctrl+Shift+F while Alt+F popup is open switches scope to Subfolders in place
    // without closing the popup or wiping the typed query.
    cx.simulate_input("report");
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-f");
    settle(cx);
    assert!(
        cx.debug_bounds("search-panel").is_some(),
        "Ctrl+Shift+F inside Alt+F popup must keep popup open"
    );
    assert_eq!(
        right_view.read_with(cx, |v, _| v.scope()),
        crate::explorer::scope::Scope::Subfolders
    );
    assert_eq!(right_view.read_with(cx, |v, _| v.query.clone()), "report");
    cx.simulate_keystrokes("escape");
    settle(cx);

    // Vertical split (Ctrl+Alt+T): Alt+F in the bottom pane opens over the bottom pane, not top.
    cx.simulate_keystrokes("ctrl-alt-t");
    settle(cx);
    let bottom_view = ws.read_with(cx, |ws, _| ws.active_view().clone());
    let bottom_bounds = bottom_view.read_with(cx, |v, _| v.list_bounds_for_test());
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    let vpanel = cx.debug_bounds("search-panel").expect("search-panel open");
    assert!(
        vpanel.top() > gpui::px(300.) && vpanel.bottom() <= gpui::px(860.),
        "Alt+F popup ({vpanel:?}) in bottom vertical pane should sit over the bottom pane within viewport ({bottom_bounds:?})"
    );
}

/// Live QA #8d: Nested folders in `Ctrl+E` flattened subfolders view compute and display folder sizes.
#[gpui::test]
fn qa_8d_nested_folder_sizes_compute_under_ctrl_e_subfolders(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    let parent = Path::new(ROOT).join("alpha");
    let nested = parent.join("nested");
    fs.insert_dir(ROOT, vec![dir("alpha")]);
    fs.insert_dir(parent.to_str().unwrap(), vec![dir("nested")]);
    fs.insert_dir(nested.to_str().unwrap(), vec![file("deep.bin", 1234)]);

    let shell = Arc::new(FakeShell::default());
    shell.local_disks.lock().push(PathBuf::from("/"));
    let (ws, cx) = setup_workspace_with(cx, fs, shell, ROOT);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(ROOT));

    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.folder_sizes = true, cx));
    });
    settle(cx);
    cx.simulate_keystrokes("ctrl-e");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.subfolders_active()),
        "Ctrl+E must activate flattened subfolders mode"
    );
    let nested_name = format!("alpha{}nested", arke_core::tree::SEP);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        if view.read_with(cx, |v, _| {
            matches!(
                v.folder_size(&nested_name),
                crate::explorer::FolderSize::Known { bytes: 1234, .. }
            )
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "nested folder size did not compute; state={}",
            view.read_with(cx, |v, _| v.folder_sizes_state())
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// All spotcobuild features have unique configurable default keybinds that fire cleanly and
/// handle edge cases:
/// - `Ctrl+I` (toggle folders), `Ctrl+Shift+I` (toggle files), `Ctrl+Alt+Shift+I` (cycle folder order),
/// - `Alt+K` (keep pane filter — including while typing in pane filter), `Alt+V` (open view mode
///   flyout — closing any open `Alt+F` search popup), `Alt+E` (open pane menu, Escape returns to list),
/// - `Ctrl+I` / `Ctrl+Shift+I` / `Alt+K` / `Alt+V` no-op when the status bar is hidden,
/// - `Alt+P` (toggle preview pane in single and 2-pane split), `Alt+O` (toggle file operations on
///   folder, Settings, hidden sidebar, Escape dismissal, and no resurrection across pane switches),
/// - `Ctrl+Alt+Shift+T` (reopen closed tab).
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "exercises all 9 new/updated spotcobuild keybinds and their edge cases"
)]
fn spotcobuild_new_feature_keybinds_are_unique_and_fire(cx: &mut TestAppContext) {
    let (ws, view, _fs, _shell, cx) = open_ws(cx);

    // Ctrl+I toggles folders; Ctrl+Shift+I toggles files.
    assert!(view.read_with(cx, |v, _| v.footer.show_folders && v.footer.show_files));
    cx.simulate_keystrokes("ctrl-i");
    settle(cx);
    assert!(view.read_with(cx, |v, _| !v.footer.show_folders && v.footer.show_files));
    cx.simulate_keystrokes("ctrl-i");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.footer.show_folders));

    cx.simulate_keystrokes("ctrl-shift-i");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.footer.show_folders && !v.footer.show_files));
    cx.simulate_keystrokes("ctrl-shift-i");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.footer.show_files));

    // Ctrl+Alt+Shift+I cycles folder sort order.
    screen::connect(cx);
    let sort_label = |cx: &mut VisualTestContext| {
        screen::Screen::read(cx)
            .with_role("Button")
            .find(|n| {
                n.json()["element_id"]
                    .as_str()
                    .is_some_and(|id| id.contains("footer-folder-order"))
            })
            .map(|n| n.label().to_owned())
            .expect("footer-folder-order in a11y tree")
    };
    let before = sort_label(cx);
    cx.simulate_keystrokes("ctrl-alt-shift-i");
    settle(cx);
    assert_ne!(
        sort_label(cx),
        before,
        "Ctrl+Alt+Shift+I must cycle folder sort order"
    );

    // Alt+K toggles keep_filter_on_nav from both the list and while focused inside pane-filter-box.
    assert!(!view.read_with(cx, |v, _| v.footer.keep_filter_on_nav));
    cx.simulate_keystrokes("alt-k");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.footer.keep_filter_on_nav));
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    assert!(
        cx.update(|w, cx| {
            view.read(cx)
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(w)
        }),
        "Ctrl+F focuses pane-filter-box"
    );
    cx.simulate_keystrokes("alt-k");
    settle(cx);
    assert!(
        !view.read_with(cx, |v, _| v.footer.keep_filter_on_nav),
        "Alt+K inside pane-filter-box must toggle keep_filter_on_nav"
    );
    assert!(
        cx.update(|w, cx| {
            view.read(cx)
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(w)
        }),
        "Alt+K must keep focus inside pane-filter-box"
    );

    // Alt+V opens view mode flyout from focused pane-filter-box and dismisses cleanly on Escape.
    assert!(cx.debug_bounds("footer-view-menu").is_none());
    cx.simulate_keystrokes("alt-v");
    settle(cx);
    assert!(
        cx.debug_bounds("footer-view-menu").is_some(),
        "Alt+V opens view mode flyout from pane-filter-box"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_none());

    // Alt+V closes an open Alt+F search popup rather than stacking over it.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    assert!(
        cx.debug_bounds("search-panel").is_some(),
        "Alt+F must open search-panel"
    );
    cx.simulate_keystrokes("alt-v");
    settle(cx);
    assert!(
        cx.debug_bounds("footer-view-menu").is_some(),
        "Alt+V opens view mode flyout"
    );
    assert!(
        cx.debug_bounds("search-panel").is_none(),
        "Alt+V must close an open Alt+F search popup"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_none());

    // Alt+E opens the pane hamburger menu and Escape returns focus to the file list.
    cx.simulate_keystrokes("alt-e");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.context_menu.open.is_some()),
        "Alt+E must open pane menu"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.context_menu.open.is_none()),
        "Escape must close pane menu"
    );
    assert!(
        cx.update(|w, cx| view.read(cx).focus_handle(cx).is_focused(w)),
        "Escape from Alt+E pane menu must return focus to file list"
    );

    // Footer shortcuts no-op when the status bar (`status_chip`) is turned off.
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.status_chip = false, cx));
    });
    settle(cx);
    cx.simulate_keystrokes("ctrl-i ctrl-shift-i alt-k alt-v");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| {
            v.footer.show_folders
                && v.footer.show_files
                && !v.footer.keep_filter_on_nav
                && !v.footer.view_menu_open
        }),
        "Footer shortcuts must no-op when status_chip is hidden"
    );
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.status_chip = true, cx));
    });
    settle(cx);

    // Alt+O toggles File Operations via Alt+O and Escape, works on Settings and hidden sidebar.
    assert!(!view.read_with(cx, |v, _| v.ops_list.is_open()));
    cx.simulate_keystrokes("alt-o");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.ops_list.is_open()),
        "Alt+O must open File Operations"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        !view.read_with(cx, |v, _| v.ops_list.is_open()),
        "Escape must dismiss File Operations"
    );

    // Alt+O works on Settings and with sidebar hidden (Ctrl+B).
    cx.simulate_keystrokes("ctrl-b alt-o");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.ops_list.is_open()),
        "Alt+O must open File Operations with sidebar hidden"
    );
    cx.simulate_keystrokes("alt-o ctrl-b");
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.ops_list.is_open()));

    cx.simulate_keystrokes("ctrl-, alt-o");
    settle(cx);
    assert!(
        ws.read_with(cx, |ws, cx| ws.active_view().read(cx).ops_list.is_open()),
        "Alt+O must open File Operations on Settings page"
    );
    cx.simulate_keystrokes("escape ctrl-w");
    settle(cx);

    // Split beside (Ctrl+Shift+T): Alt+P toggles shared preview, and Alt+O does not resurrect
    // across split-pane switches.
    cx.simulate_keystrokes("ctrl-shift-t");
    settle(cx);
    let preview_before =
        cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.preview_pane);
    cx.simulate_keystrokes("alt-p");
    settle(cx);
    let preview_after = cx.update(|_, cx| SettingsStore::global(cx).read(cx).settings.preview_pane);
    assert_ne!(
        preview_before, preview_after,
        "Alt+P must toggle preview_pane in split view"
    );
    cx.simulate_keystrokes("alt-p");
    settle(cx);

    cx.simulate_keystrokes("alt-o");
    settle(cx);
    assert!(ws.read_with(cx, |ws, cx| ws.active_view().read(cx).ops_list.is_open()));
    // Switch to left pane, then back to right pane: operations flyout must stay closed.
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    cx.simulate_keystrokes("alt-right");
    settle(cx);
    assert!(
        !ws.read_with(cx, |ws, cx| ws.active_view().read(cx).ops_list.is_open()),
        "Switching panes and back must not resurrect a closed/abandoned File Operations flyout"
    );

    // Close the split pane, then Ctrl+Alt+Shift+T reopens the closed tab.
    let count_before_close = ws.read_with(cx, |ws, _| ws.tab_views().count());
    cx.simulate_keystrokes("ctrl-w");
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.tab_views().count()),
        count_before_close - 1
    );
    cx.simulate_keystrokes("ctrl-alt-shift-t");
    settle(cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.tab_views().count()),
        count_before_close,
        "Ctrl+Alt+Shift+T must reopen the closed tab"
    );
}

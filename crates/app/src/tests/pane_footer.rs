// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Pane footer controls (#377): folder and file visibility toggles with eligible counts,
//! composition with text filtering, hidden-item visibility, sorting, and search results,
//! per-pane isolation in split view, and the upward view-mode flyout.

use gpui::{Bounds, Focusable as _, Modifiers, MouseButton, Pixels, px, size};

use super::*;
use crate::explorer::scope::Scope;
use crate::explorer::{IconSize, ViewDetails, ViewIcons, ViewMode};
use crate::global_search::{GlobalSearch, Roots};
use crate::settings::{SettingsStore, SidebarSection};
use crate::shelf::ShelfStore;

#[cfg(windows)]
const DIR: &str = r"C:\footer";
#[cfg(not(windows))]
const DIR: &str = "/footer";
#[cfg(windows)]
const OTHER: &str = r"C:\other_footer";
#[cfg(not(windows))]
const OTHER: &str = "/other_footer";

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} drawn"))
}

fn click_sel(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx);
}

fn visible_names(cx: &mut VisualTestContext, view: &Entity<Explorer>) -> Vec<String> {
    view.read_with(cx, |v, _| {
        v.view()
            .map_or_default(|entries| entries.iter().map(|e| e.name.to_string()).collect())
    })
}

fn open_mixed(
    cx: &mut TestAppContext,
    width: f32,
) -> (
    Entity<Workspace>,
    Entity<Explorer>,
    Arc<FakeFs>,
    &mut VisualTestContext,
) {
    let fs = FakeFs::new();
    let hidden_file = Entry::new(".secret", EntryKind::File, 5, None, 0x2);
    fs.insert_dir(
        DIR,
        vec![
            dir("alpha_dir"),
            dir("beta_dir"),
            file("alpha.txt", 10),
            file("beta.txt", 20),
            file("gamma.rs", 30),
            hidden_file,
        ],
    );
    fs.insert_dir(
        Path::new(DIR).join("alpha_dir"),
        vec![file("nested.txt", 4)],
    );
    fs.insert_dir(Path::new(DIR).join("beta_dir"), vec![]);
    fs.insert_dir(OTHER, vec![dir("only_dir"), file("only_file.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load mixed", loaded(DIR));
    cx.simulate_resize(size(px(width), px(650.)));
    settle(cx);
    (ws, view, fs, cx)
}

/// Mixed file/folder listing: independent toggles, eligible pre-toggle counts with zero extra
/// filesystem reads, empty filtered state when both are off, and clean restoration.
#[gpui::test]
fn folders_and_files_toggles_filter_independently_and_keep_counts(cx: &mut TestAppContext) {
    let (_ws, view, fs, cx) = open_mixed(cx, 1200.);
    screen::connect(cx);
    // Wait for initial folder-size reads to settle so read_dir counts are deterministic.
    wait_until(cx, &view, "initial folder sizes settled", |v| {
        matches!(
            v.folder_size("alpha_dir"),
            crate::explorer::FolderSize::Known { .. }
        ) && matches!(
            v.folder_size("beta_dir"),
            crate::explorer::FolderSize::Known { .. }
        )
    });
    let initial_reads = fs.read_dir_calls();

    // Default: both on, hidden `.secret` excluded (2 folders, 3 files).
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((2, 3)));
    assert_eq!(visible_names(cx, &view).len(), 5);
    assert!(cx.debug_bounds("footer-toggle-folders").is_some());
    assert!(cx.debug_bounds("footer-toggle-files").is_some());
    assert!(cx.debug_bounds("footer-view-mode").is_some());

    // Accessible states reflect active toggles.
    let a11y_toggled = |cx: &mut VisualTestContext, needle: &str| -> Option<String> {
        screen::Screen::read(cx)
            .in_order()
            .into_iter()
            .find(|n| n.label().contains(needle))
            .and_then(|n| n.json()["aria"]["toggled"].as_str().map(str::to_owned))
    };
    assert_eq!(
        a11y_toggled(cx, "Showing 2 folders").as_deref(),
        Some("True")
    );
    assert_eq!(a11y_toggled(cx, "Showing 3 files").as_deref(), Some("True"));

    // Toggle folders OFF: only 3 files remain; counts still show (2, 3); zero extra disk reads.
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(
        visible_names(cx, &view),
        ["alpha.txt", "beta.txt", "gamma.rs"]
    );
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((2, 3)));
    assert_eq!(fs.read_dir_calls(), initial_reads, "no extra fs read");
    assert_eq!(
        a11y_toggled(cx, "Hiding 2 folders").as_deref(),
        Some("False")
    );
    assert_eq!(a11y_toggled(cx, "Showing 3 files").as_deref(), Some("True"));

    // Toggle files OFF too (both OFF): filtered empty state with restore button, controls remain
    // accessible, counts still show (2, 3).
    click_sel(cx, "footer-toggle-files");
    assert!(visible_names(cx, &view).is_empty());
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((2, 3)));
    assert!(
        cx.debug_bounds("footer-restore-all").is_some(),
        "empty state explains footer filtering and offers restore"
    );
    assert!(cx.debug_bounds("footer-toggle-folders").is_some());
    assert!(cx.debug_bounds("footer-toggle-files").is_some());
    assert_eq!(fs.read_dir_calls(), initial_reads, "still no extra fs read");

    // Re-enable folders independently: only the 2 folders appear.
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "beta_dir"]);
    assert!(cx.debug_bounds("footer-restore-all").is_none());

    // Turn folders back off, then use the restore button to turn both back on at once.
    click_sel(cx, "footer-toggle-folders");
    assert!(cx.debug_bounds("footer-restore-all").is_some());
    click_sel(cx, "footer-restore-all");
    assert_eq!(
        visible_names(cx, &view),
        ["alpha_dir", "beta_dir", "alpha.txt", "beta.txt", "gamma.rs"]
    );
    assert_eq!(
        fs.read_dir_calls(),
        initial_reads,
        "restore uses loaded data"
    );
}

/// Composes with text filtering, hidden-item visibility settings, and sorting.
#[gpui::test]
fn toggles_compose_with_text_filter_hidden_setting_and_sorting(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);

    // Type text filter "alpha": 1 eligible folder (`alpha_dir`) and 1 eligible file (`alpha.txt`).
    cx.dispatch_action(FocusFilter);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    settle(cx);
    wait_until(cx, &view, "text filter applied", |v| {
        v.view().is_some_and(|e| e.len() == 2)
    });
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((1, 1)));

    // Hide folders while "alpha" text filter is active: only `alpha.txt` stays, counts stay (1, 1).
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(visible_names(cx, &view), ["alpha.txt"]);
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((1, 1)));

    // Hide files too -> filtered empty state, then restore both.
    click_sel(cx, "footer-toggle-files");
    assert!(visible_names(cx, &view).is_empty());
    assert!(cx.debug_bounds("footer-restore-all").is_some());
    click_sel(cx, "footer-restore-all");
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);

    // Clear text filter; descending sort order is preserved when toggling files only.
    cx.simulate_keystrokes("escape");
    settle(cx);
    wait_until(cx, &view, "filter cleared", |v| {
        v.view().is_some_and(|e| e.len() == 5)
    });
    view.update(cx, |v, cx| {
        let mut sort = v.sort;
        sort.ascending = false;
        v.set_sort(sort, cx);
    });
    settle(cx);
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(
        visible_names(cx, &view),
        ["gamma.rs", "beta.txt", "alpha.txt"]
    );
}

/// Active-pane isolation in split view: toggling categories or switching view mode in one pane
/// does not alter the other pane.
#[gpui::test]
fn footer_controls_are_isolated_per_pane_in_split_view(cx: &mut TestAppContext) {
    let (ws, left, _fs, cx) = open_mixed(cx, 1400.);
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    cx.run_until_parked();
    let right = ws.update(cx, |ws, _| ws.pane_views()[1].clone());
    right.update(cx, |e, cx| {
        e.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &right, "right pane", loaded(OTHER));
    settle(cx);

    // Toggle folders OFF in left pane only.
    left.update(cx, Explorer::toggle_show_folders);
    settle(cx);
    assert_eq!(
        visible_names(cx, &left),
        ["alpha.txt", "beta.txt", "gamma.rs"]
    );
    assert_eq!(
        visible_names(cx, &right),
        ["only_dir", "only_file.txt"],
        "right pane unaffected by left pane toggle"
    );
    assert_eq!(left.read_with(cx, |v, _| v.category_counts()), Some((2, 3)));
    assert_eq!(
        right.read_with(cx, |v, _| v.category_counts()),
        Some((1, 1))
    );

    // Switch view mode in the right pane via its footer flyout (`debug_bounds` returns the last
    // drawn pane, i.e. right); left pane remains Details.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    click_sel(cx, "footer-view-list");
    assert_eq!(right.read_with(cx, |v, _| v.view_mode), ViewMode::List);
    assert_eq!(
        left.read_with(cx, |v, _| v.view_mode),
        ViewMode::Details,
        "left pane keeps its own view mode"
    );
}

/// Upward view-mode flyout opens anchored above the footer trigger, switches between all
/// supported modes and icon sizes, and dismisses on selection, Escape, and outside clicks.
#[gpui::test]
fn view_mode_flyout_opens_upward_selects_modes_and_dismisses(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Details);

    // Open upward flyout by clicking trigger.
    let trigger = bounds(cx, "footer-view-mode");
    click_sel(cx, "footer-view-mode");
    let menu = bounds(cx, "footer-view-menu");
    assert!(
        menu.bottom() <= trigger.top() + px(2.),
        "flyout opens upward above trigger: menu={menu:?}, trigger={trigger:?}"
    );

    // Select List view -> applies and dismisses.
    click_sel(cx, "footer-view-list");
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::List);
    assert!(cx.debug_bounds("footer-view-menu").is_none());

    // Select Small icons -> switches to Icons at IconSize::SMALL and dismisses.
    click_sel(cx, "footer-view-mode");
    click_sel(cx, "footer-view-icons-small");
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Icons);
    assert_eq!(view.read_with(cx, |v, _| v.icons.size), IconSize::SMALL);
    assert!(cx.debug_bounds("footer-view-menu").is_none());

    // Select Extra large icons -> switches to Icons at IconSize::EXTRA_LARGE.
    click_sel(cx, "footer-view-mode");
    click_sel(cx, "footer-view-icons-xl");
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Icons);
    assert_eq!(
        view.read_with(cx, |v, _| v.icons.size),
        IconSize::EXTRA_LARGE
    );

    // Select Columns and Photos.
    click_sel(cx, "footer-view-mode");
    click_sel(cx, "footer-view-columns");
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Columns);
    click_sel(cx, "footer-view-mode");
    click_sel(cx, "footer-view-photos");
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Photos);

    // Escape dismisses flyout without changing view mode.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Photos);

    // Clicking outside (scrim) dismisses flyout.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    let outside = gpui::point(px(400.), px(200.));
    cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_none());
}

/// Footer controls fit cleanly inside the thin status row in narrow windows without overlapping
/// file rows or clipping outside the row.
#[gpui::test]
fn footer_controls_fit_cleanly_in_narrow_window(cx: &mut TestAppContext) {
    let (_ws, _view, _fs, cx) = open_mixed(cx, 560.);
    let row = bounds(cx, "status-row");
    let list = bounds(cx, "file-list");
    let controls = bounds(cx, "pane-footer-controls");
    let filter = bounds(cx, "pane-filter-group");
    assert!(list.bottom() <= row.top() + px(0.5), "never covers rows");
    assert!(
        row.size.height <= crate::theme::s_24() + px(1.),
        "status row stays thin: {row:?}"
    );
    assert!(
        cx.debug_bounds("footer-folder-order").is_some(),
        "folder sort order cycle control is drawn"
    );
    assert!(
        controls.right() <= row.right() + px(1.) && controls.left() >= filter.right() - px(1.),
        "controls fit inside row clear of pane filter: filter={filter:?}, controls={controls:?}, row={row:?}"
    );
}

/// Composes with subfolder search results: counts reflect eligible folder & file hits, toggles
/// filter hits without re-walking, and disabling both shows the filtered empty state.
#[gpui::test]
fn toggles_compose_with_search_results(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(DIR, vec![dir("alpha_sub"), file("alpha_root.txt", 12)]);
    fs.insert_dir(
        Path::new(DIR).join("alpha_sub"),
        vec![dir("alpha_deep"), file("alpha_nested.txt", 8)],
    );
    fs.insert_dir(Path::new(DIR).join("alpha_sub").join("alpha_deep"), vec![]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load root", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    settle(cx);
    wait_until(cx, &view, "search hits", |v| {
        v.search
            .results
            .as_ref()
            .is_some_and(|r| !r.searching && r.hits.len() == 4)
    });
    settle(cx);

    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((2, 2)));
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(
        view.read_with(cx, |v, _| v
            .search
            .results
            .as_ref()
            .map_or(0, |r| r.hits.len())),
        2,
        "only file hits remain"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.category_counts()),
        Some((2, 2)),
        "pre-toggle counts stay intact"
    );

    click_sel(cx, "footer-toggle-files");
    assert_eq!(
        view.read_with(cx, |v, _| v
            .search
            .results
            .as_ref()
            .map_or(0, |r| r.hits.len())),
        0
    );
    assert!(
        cx.debug_bounds("footer-restore-all").is_some(),
        "filtered empty state shown in search mode too"
    );
    click_sel(cx, "footer-restore-all");
    assert_eq!(
        view.read_with(cx, |v, _| v
            .search
            .results
            .as_ref()
            .map_or(0, |r| r.hits.len())),
        4
    );
}

/// Regression (Critical #1): text filter with similar results + category toggle OFF in Icons view
/// and grouped Details view must never slice out of bounds or panic.
#[gpui::test]
fn text_filter_with_similar_row_and_category_toggle_does_not_panic(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![
            dir("validrive_dir"),
            file("validrive_exact.txt", 10),
            file("vacation_list_drive.txt", 10),
            file("valid_drive_notes.md", 20),
        ],
    );
    fs.insert_dir(Path::new(DIR).join("validrive_dir"), vec![]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    // Icons view with text filter ("validrive" -> 2 exact items + closed similar row), then hide
    // folders so visible view shrinks to 1 while unfiltered filter result still has 2 entries.
    cx.dispatch_action(ViewIcons);
    settle(cx);
    cx.dispatch_action(FocusFilter);
    cx.run_until_parked();
    cx.simulate_input("validrive");
    wait_until(cx, &view, "filter applied", |v| {
        v.view().is_some_and(|e| e.len() == 2)
    });
    settle(cx);

    click_sel(cx, "footer-toggle-folders");
    assert_eq!(visible_names(cx, &view), ["validrive_exact.txt"]);
    view.read_with(cx, |v, _| {
        let len = v.view().map_or(0, |e| e.len());
        assert_eq!(v.similar_row().map(|(at, _)| at), Some(1));
        assert!(1 <= len);
    });

    // Open similar results (1 exact file + 2 similar files visible), still in Icons view.
    view.update(cx, Explorer::toggle_similar);
    settle(cx);
    assert_eq!(visible_names(cx, &view).len(), 3);

    // Also exercise grouped Details view with folders hidden and exact + similar items present.
    cx.dispatch_action(ViewDetails);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.group_rows = true, cx));
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        let len = v.view().map_or(0, |e| e.len());
        if let Some((at, _)) = v.similar_row() {
            assert!(at <= len, "grouped similar row index {at} exceeds {len}");
        }
    });
}

/// Regression (Critical #2): enabling footer category filtering must disable Details Tree mode
/// so `tree_active()` / `tree_flat()` never desync from `view()`.
#[gpui::test]
fn details_tree_disables_while_category_filter_is_active(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.details_tree = true, cx));
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.tree_active()));

    // Expand `alpha_dir` via right arrow on row 0 so the tree is actively flattening children.
    let row0 = bounds(cx, "row-0").center();
    cx.simulate_click(row0, Modifiers::none());
    cx.simulate_keystrokes("right");
    wait_until(cx, &view, "tree expanded", |v| {
        v.tree_expanding() && v.view().is_some_and(|e| e.len() == 6)
    });
    settle(cx);

    // Hiding files disables tree mode cleanly instead of desyncing `tree_flat()` from `view()`.
    click_sel(cx, "footer-toggle-files");
    view.read_with(cx, |v, _| {
        assert!(
            !v.tree_active(),
            "tree_active must be false while category filtering"
        );
        assert!(!v.tree_expanding());
    });
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "beta_dir"]);

    // Restoring categories brings Details Tree back.
    click_sel(cx, "footer-toggle-files");
    assert!(view.read_with(cx, |v, _| v.tree_active()));
}

/// Regression (Critical #3): `search.unfiltered` must stay in sync when closing Similar results,
/// switching search scopes, and renaming hits while a category filter is active.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn search_unfiltered_stays_in_sync_across_similar_close_scope_switch_and_rename(
    cx: &mut TestAppContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![
            dir("validrive_dir"),
            file("validrive.txt", 10),
            file("valid_drive_notes.md", 20),
        ],
    );
    fs.insert_dir(Path::new(DIR).join("validrive_dir"), vec![]);
    let shell = Arc::new(FakeShell::default());
    apply_to_fake_fs(&fs, &shell);
    *shell.disk.lock() = Some(Arc::clone(&fs));
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    // 3a: Open similar results, hide folders, close similar results, then restore folders:
    // the dropped similar hit must NOT come back from stale `search.unfiltered`.
    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("validrive");
    wait_until(cx, &view, "exact hits", |v| final_hits(v).len() == 2);
    view.update(cx, Explorer::toggle_similar);
    wait_until(cx, &view, "with similar", |v| final_hits(v).len() == 3);
    settle(cx);

    click_sel(cx, "footer-toggle-folders");
    assert_eq!(view.read_with(cx, |v, _| final_hits(v).len()), 2);

    view.update(cx, Explorer::toggle_similar);
    settle(cx);
    assert_eq!(
        view.read_with(cx, |v, _| final_hits(v).len()),
        1,
        "similar hit dropped while folders hidden"
    );

    click_sel(cx, "footer-toggle-folders");
    assert_eq!(
        view.read_with(cx, |v, _| final_hits(v).len()),
        2,
        "restoring folders must not resurrect dropped similar hit"
    );

    // 3c: Hide folders, rename `validrive.txt` -> `kept_name.txt`, then restore folders:
    // `search.unfiltered` must carry the renamed hit rather than reverting to `validrive.txt`.
    click_sel(cx, "footer-toggle-folders");
    let row0 = bounds(cx, "row-0").center();
    cx.simulate_click(row0, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("f2 ctrl-a");
    cx.simulate_input("kept_name.txt");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "renamed hit", |v| {
        final_hits(v).iter().any(|h| h.ends_with("kept_name.txt"))
    });
    settle(cx);

    click_sel(cx, "footer-toggle-folders");
    let restored = view.read_with(cx, |v, _| final_hits(v));
    assert!(
        restored.iter().any(|h| h.ends_with("kept_name.txt")),
        "restoring categories kept renamed hit: {restored:?}"
    );
    assert!(
        !restored.iter().any(|h| h.ends_with("validrive.txt")),
        "old pre-rename hit must not reappear: {restored:?}"
    );

    // 3b: Switching to Computer scope when global search is unavailable must clear
    // `search.unfiltered` so stale subfolder counts do not linger.
    view.update(cx, |v, cx| v.set_scope(Scope::Computer, cx));
    settle(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.category_counts()),
        None,
        "scope switch cleared stale unfiltered counts"
    );
}

/// Regression (Major #4): opening the footer view-mode flyout via accessibility / keyboard and
/// dismissing with Escape (or picking a view) must return focus to the file list rather than
/// stranding focus on an unreachable handle.
#[gpui::test]
fn keyboard_footer_view_menu_returns_focus_to_list(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    screen::connect(cx);

    let tip = t!("footer.view_mode_tip", mode = t!("menu.view_details")).into_owned();
    screen::expand(cx, &tip);
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_some());

    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_none());
    let list_focused = cx.update(|window, cx| view.read(cx).focus_handle(cx).is_focused(window));
    assert!(list_focused, "Escape returns focus to the file list");

    // Open again via a11y, move down to List, press Enter -> applies List and focuses file list.
    screen::expand(cx, &tip);
    settle(cx);
    cx.simulate_keystrokes("down enter");
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::List);
    let list_focused = cx.update(|window, cx| view.read(cx).focus_handle(cx).is_focused(window));
    assert!(
        list_focused,
        "picking a view returns focus to the file list"
    );
}

/// Regression (Major #5): competing overlays, inputs, and navigation dismiss an open footer
/// view-mode flyout so its scrim never stays up over another modal or text box.
#[gpui::test]
fn footer_view_menu_dismisses_on_inputs_navigation_and_menus(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);

    // Path bar edit (Ctrl+L) closes flyout.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    cx.dispatch_action(FocusPathBar);
    settle(cx);
    assert!(
        cx.debug_bounds("footer-view-menu").is_none(),
        "FocusPathBar closes footer flyout"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    // Search/filter box focus (Ctrl+F) closes flyout.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    cx.dispatch_action(FocusFilter);
    settle(cx);
    assert!(
        cx.debug_bounds("footer-view-menu").is_none(),
        "FocusFilter closes footer flyout"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    // Navigation closes flyout.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &view, "navigated", loaded(OTHER));
    settle(cx);
    assert!(
        cx.debug_bounds("footer-view-menu").is_none(),
        "navigation closes footer flyout"
    );

    // Opening pane menu closes flyout.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());
    view.update_in(cx, |v, window, cx| {
        v.open_pane_menu(gpui::point(px(200.), px(60.)), window, cx);
    });
    settle(cx);
    assert!(
        cx.debug_bounds("footer-view-menu").is_none(),
        "pane menu closes footer flyout"
    );
}

/// Regression (Major #6): hiding all items in a Shelf tab via footer toggles shows the category
/// filtered empty state with restore button, not "Shelf is empty".
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn shelf_with_items_hidden_by_footer_shows_category_empty_state(cx: &mut TestAppContext) {
    let (ws, _view, _fs, cx) = open_mixed(cx, 1200.);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    for section in [
                        SidebarSection::Favorites,
                        SidebarSection::ThisPc,
                        SidebarSection::Network,
                    ] {
                        st.set_hidden(section, true);
                    }
                },
                cx,
            );
        });
        ShelfStore::global(cx).update(cx, |s, cx| {
            s.add([(Path::new(DIR).join("alpha.txt"), false)], cx);
        });
    });
    settle(cx);

    click_sel(cx, "shelf-row");
    click_sel(cx, "shelf-open-tab");
    let shelf_view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &shelf_view, "shelf hits", |v| {
        v.shows_shelf() && v.search.results.as_ref().is_some_and(|r| r.hits.len() == 1)
    });
    settle(cx);

    click_sel(cx, "footer-toggle-files");
    assert!(
        cx.debug_bounds("footer-restore-all").is_some(),
        "hiding shelf items shows filtered empty state with restore button"
    );
}

/// Regression (Major #10): turning off `status_chip` in Settings restores any active footer
/// category filters and closes an open view-mode flyout so items are never stranded hidden.
#[gpui::test]
fn disabling_status_chip_restores_categories_and_closes_flyout(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    click_sel(cx, "footer-toggle-folders");
    click_sel(cx, "footer-view-mode");
    assert!(view.read_with(cx, |v, _| v.category_filtering()));
    assert!(view.read_with(cx, |v, _| v.footer.view_menu_open));

    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.status_chip = false, cx));
    });
    settle(cx);

    assert!(
        !view.read_with(cx, |v, _| v.category_filtering()),
        "hiding status row restores both categories"
    );
    assert!(
        !view.read_with(cx, |v, _| v.footer.view_menu_open),
        "hiding status row closes footer view flyout"
    );
    assert_eq!(visible_names(cx, &view).len(), 5);
}

/// Regression (Minor #11): in a narrow window with an active selection showing dates and size,
/// trailing `pane-footer-controls` stay fully inside `status-row` without clipping off-screen.
#[gpui::test]
fn narrow_status_row_with_selection_keeps_footer_controls_visible(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 460.);
    view.update(cx, |v, cx| {
        v.selection.select_names([
            Arc::<str>::from("alpha.txt"),
            Arc::<str>::from("beta.txt"),
            Arc::<str>::from("gamma.rs"),
        ]);
        cx.notify();
    });
    settle(cx);

    let row = bounds(cx, "status-row");
    let controls = bounds(cx, "pane-footer-controls");
    assert!(
        controls.right() <= row.right() + px(1.),
        "controls must not clip past status row right edge: controls={controls:?}, row={row:?}"
    );
    assert!(
        controls.left() >= row.left(),
        "controls remain inside row: controls={controls:?}, row={row:?}"
    );
}

/// Regression (Minor #12): search mode omits the folder view-mode flyout trigger because view
/// mode does not apply to search result rows.
#[gpui::test]
fn search_mode_omits_footer_view_mode_trigger(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    assert!(cx.debug_bounds("footer-view-mode").is_some());

    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "search mode hits", |v| {
        v.search
            .results
            .as_ref()
            .is_some_and(|r| !r.searching && !r.hits.is_empty())
    });
    settle(cx);

    assert!(
        cx.debug_bounds("footer-view-mode").is_none(),
        "view-mode trigger hidden in search mode"
    );
    assert!(cx.debug_bounds("footer-toggle-folders").is_some());
    assert!(cx.debug_bounds("footer-toggle-files").is_some());
}

/// Regression (Minor #13): when Icons view uses a custom intermediate size between presets,
/// opening the flyout from keyboard highlights the nearest `Icons*` preset instead of Details.
#[gpui::test]
fn custom_icon_size_flyout_defaults_to_nearest_icons_preset(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    screen::connect(cx);

    cx.dispatch_action(ViewIcons);
    view.update(cx, |v, cx| {
        v.icons.size = IconSize::from_px(180.);
        cx.notify();
    });
    settle(cx);

    let tip = t!("footer.view_mode_tip", mode = t!("view.icons")).into_owned();
    screen::expand(cx, &tip);
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);

    assert_eq!(
        view.read_with(cx, |v, _| v.view_mode),
        ViewMode::Icons,
        "Enter on initial choice must stay in Icons, not jump to Details"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.icons.size),
        IconSize::EXTRA_LARGE,
        "180px is nearest to Extra Large (192px)"
    );
}

/// Regression (Major #9): Czech `footer.hidden_hint` must use Latin characters only (no Cyrillic
/// homoglyph `к`).
#[test]
fn czech_footer_hidden_hint_uses_latin_script_only() {
    let hint = t!("footer.hidden_hint", locale = "cs");
    assert!(
        !hint.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)),
        "Czech locale string contains Cyrillic character: {hint:?}"
    );
}

/// Regression (Minor #14): multiline tooltips wrap based on the longest individual line rather
/// than total character count across lines.
#[test]
fn multiline_tooltip_wraps_per_line() {
    let tip = "C:\\short\\folder\\path\n10 GB free of 50 GB\nDisconnected";
    assert!(tip.chars().count() > 48);
    assert!(
        !crate::workspace::wraps_in_tooltip(tip),
        "short multiline tooltip should not force max width"
    );
    let long_line = "C:\\very\\long\\folder\\path\\that\\exceeds\\forty_eight_characters\nShort";
    assert!(crate::workspace::wraps_in_tooltip(long_line));
}

/// Regression (Major #8): live "This PC" search inspects unfiltered results rather than
/// category-filtered `search.results`, so hiding folders while auto-opened similar folder hits
/// exist does not drop those similar hits when a live disk change adds an exact match.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn live_pc_search_uses_unfiltered_hits_when_category_filtered(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\t", vec![]);
    fs.insert_dir(
        r"C:\tools",
        vec![dir("valid_drive_sub"), file("unrelated.txt", 10)],
    );
    fs.insert_dir(r"C:\tools\valid_drive_sub", vec![]);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), r"C:\t");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\t"));
    cx.simulate_resize(size(px(1200.), px(650.)));
    cx.update(|_, cx| {
        GlobalSearch::init(
            Arc::clone(&fs) as Arc<dyn arke_core::Fs>,
            shell as Arc<dyn Shell>,
            Roots::Fixed(vec![PathBuf::from(r"C:\")]),
            None,
            cx,
        );
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.global_search = true, cx));
    });
    cx.dispatch_action(FocusFilter);
    cx.simulate_input("validrive");
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_scope(Scope::Computer, cx);
            v.keep_filter_focus(window, cx);
        });
    });

    let wait_settled = |cx: &mut VisualTestContext, view: &Entity<Explorer>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            let built = cx.update(|_, cx| {
                let global = GlobalSearch::global(cx).unwrap();
                let global = global.read(cx);
                global.status.count.is_some() && global.status.scanning.is_none()
            });
            if built && view.update(cx, |v, _| v.pc_settled()) {
                return;
            }
            assert!(Instant::now() < deadline, "pc search settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait_settled(cx, &view);
    settle(cx);

    // Only the similar folder `valid_drive_sub` matched (auto-opened as `SimilarRow::Only`).
    assert_eq!(
        view.read_with(cx, |v, _| final_hits(v)),
        [r"C:\tools\valid_drive_sub"]
    );

    // Hide folders: visible hits become empty, while unfiltered still has `similar == 1`.
    click_sel(cx, "footer-toggle-folders");
    assert!(view.read_with(cx, |v, _| final_hits(v).is_empty()));

    // A live disk change adds an exact file match `validrive_exact.txt`.
    fs.add_file(Path::new(r"C:\tools"), "validrive_exact.txt", 1);
    fs.emit(
        Path::new(r"C:\"),
        &arke_core::fs::WatchEvent::Changed(vec![PathBuf::from(r"C:\tools\validrive_exact.txt")]),
    );
    wait_until(cx, &view, "exact file arrived live", |v| {
        v.pc_settled() && final_hits(v) == [r"C:\tools\validrive_exact.txt"]
    });
    settle(cx);

    // Restoring folders must still include the similar folder hit `valid_drive_sub` (the live
    // re-query kept requesting similar hits because unfiltered `similar > 0`).
    click_sel(cx, "footer-toggle-folders");
    let hits = view.read_with(cx, |v, _| final_hits(v));
    assert!(
        hits.iter().any(|h| h.ends_with("validrive_exact.txt")),
        "exact file present: {hits:?}"
    );
    assert!(
        hits.iter().any(|h| h.ends_with("valid_drive_sub")),
        "similar folder preserved across live PC update: {hits:?}"
    );
}

/// Regression (Critical #4): toggling a footer category while inline rename is open on an item
/// of that category must cancel the rename, restore focus to the file list, and never dispatch a
/// rename on the hidden item.
#[gpui::test]
fn toggling_category_cancels_inline_rename_on_hidden_item(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(DIR, vec![dir("alpha_dir"), file("alpha.txt", 10)]);
    fs.insert_dir(Path::new(DIR).join("alpha_dir"), vec![]);
    let shell = Arc::new(FakeShell::default());
    apply_to_fake_fs(&fs, &shell);
    *shell.disk.lock() = Some(Arc::clone(&fs));
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    // Select `alpha_dir` (row 0) and start F2 inline rename.
    let row0 = bounds(cx, "row-0").center();
    cx.simulate_click(row0, Modifiers::none());
    cx.simulate_keystrokes("f2 ctrl-a");
    cx.simulate_input("renamed_hidden");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.renaming.is_some()));

    // Hide folders via footer toggle: rename must cancel immediately and focus return to list.
    click_sel(cx, "footer-toggle-folders");
    assert!(
        view.read_with(cx, |v, _| v.renaming.is_none()),
        "hiding renamed folder cancels inline rename"
    );
    assert!(
        cx.update(|window, cx| view.read(cx).focus_handle(cx).is_focused(window)),
        "focus returns to the file list"
    );

    // Pressing Enter must NOT dispatch a rename on the hidden folder.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        shell.ops().is_empty(),
        "no rename op dispatched for hidden folder: {:?}",
        shell.ops()
    );
}

/// Regression (Critical #5): file arrivals / reveals / new-folder creation while a category is
/// hidden must enforce the visibility invariant (hidden items are never selected and never stay
/// armed to hijack focus for delayed inline rename when the category is restored later).
#[gpui::test]
fn file_ops_under_active_category_filter_never_select_or_arm_rename_for_hidden_items(
    cx: &mut TestAppContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(DIR, vec![dir("alpha_dir"), file("alpha.txt", 10)]);
    fs.insert_dir(Path::new(DIR).join("alpha_dir"), vec![]);
    let shell = Arc::new(FakeShell::default());
    apply_to_fake_fs(&fs, &shell);
    *shell.disk.lock() = Some(Arc::clone(&fs));
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    // Hide folders.
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(visible_names(cx, &view), ["alpha.txt"]);

    // 1) `select_arrived` on a hidden folder must not leave it in `self.selection`.
    view.update(cx, |v, cx| {
        v.select_arrived(vec![Arc::<str>::from("alpha_dir")], cx);
    });
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.selection.is_empty()),
        "hidden arrived folder must not be selected"
    );

    // 2) Creating a new folder (Ctrl+Shift+N) while folders are hidden must not select it or
    // leave `rename_when_appears` armed to fire when folders are toggled back ON later.
    cx.dispatch_action(crate::explorer::NewFolder);
    wait_until(cx, &view, "new folder on model", |v| {
        v.model.as_ref().is_some_and(|m| m.entries.len() == 3)
    });
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.selection.is_empty()),
        "hidden new folder must not remain selected"
    );

    // Restoring folders later must NOT suddenly hijack focus with inline rename or ghost selection.
    click_sel(cx, "footer-toggle-folders");
    assert!(
        view.read_with(cx, |v, _| v.renaming.is_none()),
        "restoring folders must not trigger delayed inline rename"
    );
    assert!(
        view.read_with(cx, |v, _| v.selection.is_empty()),
        "restoring folders must not reveal ghost selection"
    );
}

/// Regression (Critical #6): hiding a selected category in Search mode must unselect the hidden
/// hits without silently auto-selecting an unrelated visible hit.
#[gpui::test]
fn hiding_selected_category_in_search_does_not_auto_select_unrelated_hit(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(DIR, vec![dir("alpha_sub"), file("alpha_root.txt", 12)]);
    fs.insert_dir(Path::new(DIR).join("alpha_sub"), vec![]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "search hits", |v| {
        v.search
            .results
            .as_ref()
            .is_some_and(|r| !r.searching && r.hits.len() == 2)
    });
    settle(cx);

    // Find which row is the folder `alpha_sub` and click to select it explicitly.
    let dir_row = view.read_with(cx, |v, _| {
        v.search
            .results
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .position(|h| h.entry.is_dir_like())
            .expect("folder hit")
    });
    let sel = if dir_row == 0 { "row-0" } else { "row-1" };
    let at = bounds(cx, sel).center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.selected_hits().len()), 1);

    // Hide folders: `alpha_sub` leaves the selection, and `alpha_root.txt` must NOT be selected.
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_hits().len()),
        0,
        "hiding the selected folder must not silently select alpha_root.txt"
    );
}

/// Regression (Major): Escape in the filter box while the footer view-mode flyout is open closes
/// the flyout without wiping the user's filter text; entering search mode also closes the flyout.
#[gpui::test]
fn footer_view_menu_escape_in_filter_box_keeps_query_and_search_closes_flyout(
    cx: &mut TestAppContext,
) {
    let (_ws, view, _fs, cx) = open_mixed(cx, 1200.);
    cx.dispatch_action(FocusFilter);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "filtered", |v| {
        v.view().is_some_and(|e| e.len() == 2)
    });
    settle(cx);

    // Open footer view-mode flyout via mouse while filter box keeps focus.
    click_sel(cx, "footer-view-mode");
    assert!(cx.debug_bounds("footer-view-menu").is_some());

    // First Escape closes the flyout and preserves "alpha".
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("footer-view-menu").is_none());
    assert_eq!(
        view.read_with(cx, |v, _| v.query.clone()),
        "alpha",
        "Escape dismissed flyout without clearing filter query"
    );

    // Opening flyout then switching into search mode closes `view_menu_open` cleanly.
    click_sel(cx, "footer-view-mode");
    assert!(view.read_with(cx, |v, _| v.footer.view_menu_open));
    view.update(cx, |v, cx| v.set_scope(Scope::Subfolders, cx));
    settle(cx);
    assert!(
        !view.read_with(cx, |v, _| v.footer.view_menu_open),
        "entering search mode closes footer view flyout"
    );
}

/// Regression (Part 2 Critical #2): in search mode with mixed multi-selection (a file and a
/// folder, cursor on the folder), hiding folders keeps the cursor on the remaining selected file
/// instead of jumping onto an unrelated unselected hit at index 0.
#[gpui::test]
fn mixed_multi_select_in_search_keeps_cursor_on_remaining_selected_hit(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![
            file("alpha_a.txt", 10),
            file("alpha_b.txt", 20),
            dir("alpha_dir"),
        ],
    );
    fs.insert_dir(Path::new(DIR).join("alpha_dir"), vec![]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "3 search hits", |v| {
        v.search
            .results
            .as_ref()
            .is_some_and(|r| !r.searching && r.hits.len() == 3)
    });
    // Sort by name so order is deterministic: 0=alpha_a.txt, 1=alpha_b.txt, 2=alpha_dir (or dir
    // first). Find exact indices dynamically.
    cx.simulate_keystrokes("down");
    view.update(cx, |v, cx| {
        v.click_search_header(arke_core::SearchColumn::Name, cx);
    });
    settle(cx);

    let (file_b_row, dir_row) = view.read_with(cx, |v, _| {
        let hits = &v.search.results.as_ref().unwrap().hits;
        let b = hits
            .iter()
            .position(|h| &*h.entry.name == "alpha_b.txt")
            .unwrap();
        let d = hits.iter().position(|h| h.entry.is_dir_like()).unwrap();
        (b, d)
    });
    let row_sel = |ix: usize| ["row-0", "row-1", "row-2"][ix];
    // Click `alpha_b.txt`, then Ctrl+click `alpha_dir` (cursor lands on `alpha_dir`).
    let file_b_pt = bounds(cx, row_sel(file_b_row)).center();
    let dir_pt = bounds(cx, row_sel(dir_row)).center();
    cx.simulate_click(file_b_pt, Modifiers::none());
    cx.simulate_click(dir_pt, Modifiers::control());
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.selected_hits().len()), 2);

    // Hide folders: `alpha_dir` leaves selection, `alpha_b.txt` remains selected, and cursor must
    // point to `alpha_b.txt` (NOT unselected `alpha_a.txt` at index 0).
    click_sel(cx, "footer-toggle-folders");
    let (selected, cursor_name) = view.read_with(cx, |v, _| {
        let sel: Vec<String> = v
            .selected_hits()
            .into_iter()
            .map(|(_, h)| h.entry.name.to_string())
            .collect();
        let cur = v.search.cursor.and_then(|ix| {
            v.search
                .results
                .as_ref()
                .and_then(|r| r.hits.get(ix))
                .map(|h| h.entry.name.to_string())
        });
        (sel, cur)
    });
    assert_eq!(selected, ["alpha_b.txt"]);
    assert_eq!(
        cursor_name.as_deref(),
        Some("alpha_b.txt"),
        "cursor must follow remaining selected hit, not unselected hit 0"
    );
}

/// Regression (Part 2 Critical #4): hiding folders during a mixed batch rename in Search mode
/// prunes the hidden folder from `renaming.batch` so committing never resurrects the hidden
/// folder in `search_pick.selection`.
#[gpui::test]
fn batch_rename_in_search_prunes_hidden_category_items(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![
            dir("alpha_dir"),
            file("alpha_one.txt", 10),
            file("alpha_two.txt", 20),
        ],
    );
    fs.insert_dir(Path::new(DIR).join("alpha_dir"), vec![]);
    let shell = Arc::new(FakeShell::default());
    apply_to_fake_fs(&fs, &shell);
    *shell.disk.lock() = Some(Arc::clone(&fs));
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "3 search hits", |v| {
        v.search
            .results
            .as_ref()
            .is_some_and(|r| !r.searching && r.hits.len() == 3)
    });
    cx.simulate_keystrokes("down");
    settle(cx);

    let (dir_row, one_row, two_row) = view.read_with(cx, |v, _| {
        let hits = &v.search.results.as_ref().unwrap().hits;
        let d = hits.iter().position(|h| h.entry.is_dir_like()).unwrap();
        let o = hits
            .iter()
            .position(|h| &*h.entry.name == "alpha_one.txt")
            .unwrap();
        let t = hits
            .iter()
            .position(|h| &*h.entry.name == "alpha_two.txt")
            .unwrap();
        (d, o, t)
    });
    let row_sel = |ix: usize| ["row-0", "row-1", "row-2"][ix];
    // Select folder + both files (cursor on `alpha_one.txt`), start batch rename via F2.
    let dir_pt = bounds(cx, row_sel(dir_row)).center();
    let two_pt = bounds(cx, row_sel(two_row)).center();
    let one_pt = bounds(cx, row_sel(one_row)).center();
    cx.simulate_click(dir_pt, Modifiers::none());
    cx.simulate_click(two_pt, Modifiers::control());
    cx.simulate_click(one_pt, Modifiers::control());
    settle(cx);
    cx.simulate_keystrokes("f2");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.renaming.is_some()));

    // Hide folders while batch rename is open, then commit rename.
    click_sel(cx, "footer-toggle-folders");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("beta");
    cx.simulate_keystrokes("enter");
    settle(cx);

    // Selection must contain ONLY the visible files, never the hidden folder `alpha_dir`.
    let selected: Vec<String> = view.read_with(cx, |v, _| {
        v.search_pick
            .selection
            .names()
            .map(ToString::to_string)
            .collect()
    });
    assert!(
        !selected.iter().any(|n| n.contains("alpha_dir")),
        "hidden folder must not be resurrected in selection: {selected:?}"
    );
}

/// Regression (Opus Part 2a Major): in a large folder (`> INLINE_FILTER_MAX`) where text
/// filtering runs asynchronously, creating a new item that matches the active filter must not
/// have its selection or auto-rename prematurely dropped against the stale filter result.
#[gpui::test]
fn async_text_filter_keeps_selection_and_rename_for_matching_new_folder(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    let mut entries: Vec<Entry> = (0..crate::explorer::INLINE_FILTER_MAX + 5)
        .map(|i| file(&format!("item_{i:04}.dat"), 1))
        .collect();
    entries.push(dir("New folder existing"));
    fs.insert_dir(DIR, entries);
    fs.insert_dir(Path::new(DIR).join("New folder existing"), vec![]);
    let shell = Arc::new(FakeShell::default());
    apply_to_fake_fs(&fs, &shell);
    *shell.disk.lock() = Some(Arc::clone(&fs));
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load large dir", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    // Filter for "New folder" (runs asynchronously because len > INLINE_FILTER_MAX).
    cx.dispatch_action(FocusFilter);
    cx.run_until_parked();
    cx.simulate_input("New folder");
    wait_until(cx, &view, "async filter settled", |v| {
        v.view().is_some_and(|e| e.len() == 1)
    });
    cx.simulate_keystrokes("down");
    settle(cx);

    // Create a new folder ("New folder"), which matches the filter.
    let list_pt = bounds(cx, "file-list").center();
    cx.simulate_click(list_pt, Modifiers::none());
    cx.dispatch_action(crate::explorer::NewFolder);
    wait_until(cx, &view, "new folder visible and renaming", |v| {
        v.view().is_some_and(|e| e.len() == 2) && v.renaming.is_some()
    });
    assert!(
        view.read_with(cx, |v, _| v.renaming.is_some()),
        "matching new folder in large async-filtered folder enters inline rename"
    );
}

/// Regression (Opus Part 2b Major): toggling a footer category while a search has 0 hits must
/// not mark `search_pick.picked = true`, so later hits arriving still highlight hit 0.
#[gpui::test]
fn toggling_category_on_zero_hit_search_does_not_lock_out_first_hit_highlight(
    cx: &mut TestAppContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(DIR, vec![file("alpha.txt", 10)]);
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    // Search for something that currently has 0 hits.
    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("zzz_nomatch");
    wait_until(cx, &view, "zero hits", |v| {
        v.search
            .results
            .as_ref()
            .is_some_and(|r| !r.searching && r.hits.is_empty())
    });
    settle(cx);

    // Toggle folders OFF while there are 0 hits (nothing was under the cursor).
    click_sel(cx, "footer-toggle-folders");
    assert!(
        !view.read_with(cx, |v, _| v.search_pick.picked),
        "toggling category on 0 hits must not lock picked=true"
    );
}

/// `Ctrl+Shift+S` toggles files visibility and `Ctrl+Alt+Shift+S` toggles folders visibility in
/// the active pane only.
#[gpui::test]
fn ctrl_shift_s_and_ctrl_alt_shift_s_toggle_files_and_folders(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![dir("alpha_dir"), file("alpha.txt", 10), file("beta.md", 20)],
    );
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    assert_eq!(
        visible_names(cx, &view),
        ["alpha_dir", "alpha.txt", "beta.md"]
    );

    // Ctrl+Shift+S hides files (leaving only folders).
    cx.simulate_keystrokes("ctrl-shift-s");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha_dir"]);

    // Ctrl+Shift+S again restores files.
    cx.simulate_keystrokes("ctrl-shift-s");
    settle(cx);
    assert_eq!(
        visible_names(cx, &view),
        ["alpha_dir", "alpha.txt", "beta.md"]
    );

    // Ctrl+Alt+Shift+S hides folders (leaving only files).
    cx.simulate_keystrokes("ctrl-alt-shift-s");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha.txt", "beta.md"]);

    // Ctrl+Alt+Shift+S again restores folders.
    cx.simulate_keystrokes("ctrl-alt-shift-s");
    settle(cx);
    assert_eq!(
        visible_names(cx, &view),
        ["alpha_dir", "alpha.txt", "beta.md"]
    );
}

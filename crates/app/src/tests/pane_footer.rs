// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Pane footer controls (#377): folder and file visibility toggles with eligible counts,
//! composition with text filtering, hidden-item visibility, sorting, and search results,
//! per-pane isolation in split view, and the upward view-mode flyout.

use gpui::{Bounds, Modifiers, MouseButton, Pixels, px, size};

use super::*;
use crate::explorer::{IconSize, ViewMode};

const DIR: &str = r"C:\footer";
const OTHER: &str = r"C:\other_footer";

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
    let info = bounds(cx, "status-row-info");
    assert!(list.bottom() <= row.top() + px(0.5), "never covers rows");
    assert!(
        row.size.height <= crate::theme::s_24() + px(1.),
        "status row stays thin: {row:?}"
    );
    assert!(
        controls.right() <= row.right() + px(1.) && controls.left() >= info.right() - px(1.),
        "controls fit inside row clear of item count: info={info:?}, controls={controls:?}, row={row:?}"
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

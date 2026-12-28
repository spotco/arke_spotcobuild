// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Bottom-left pane filter and dynamic Toggle Subfolders (`Ctrl+E`) tests (#381).

use gpui::{Bounds, Focusable as _, Modifiers, MouseButton, Pixels, px, size};

use super::*;
use crate::explorer::{
    FocusPaneFilter, FocusSearch, Refresh, RenameFile, ToggleHidden, ToggleSubfolders, ViewDetails,
    ViewIcons, ViewList, ViewMode, ViewPhotos,
};
use crate::settings::SettingsStore;

#[cfg(windows)]
const DIR: &str = r"C:\pfilter";
#[cfg(not(windows))]
const DIR: &str = "/pfilter";
#[cfg(windows)]
const OTHER: &str = r"C:\pfilter_other";
#[cfg(not(windows))]
const OTHER: &str = "/pfilter_other";

fn rel(parts: &[&str]) -> String {
    parts.join(&arke_core::tree::SEP.to_string())
}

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

fn open_tree(
    cx: &mut TestAppContext,
    width: f32,
) -> (
    Entity<Workspace>,
    Entity<Explorer>,
    Arc<FakeFs>,
    &mut VisualTestContext,
) {
    let fs = FakeFs::new();
    let hidden_dir = Entry::new(".git", EntryKind::Dir, 0, None, 0x2);
    let hidden_file = Entry::new(".secret", EntryKind::File, 5, None, 0x2);
    fs.insert_dir(
        DIR,
        vec![
            dir("alpha_dir"),
            dir("log"),
            hidden_dir,
            file("alpha.txt", 10),
            file("beta.txt", 20),
            file("gamma.rs", 30),
            hidden_file,
        ],
    );
    fs.insert_dir(
        Path::new(DIR).join("alpha_dir"),
        vec![dir("deep"), file("nested.txt", 40)],
    );
    fs.insert_dir(
        Path::new(DIR).join("alpha_dir").join("deep"),
        vec![file("leaf.rs", 50)],
    );
    fs.insert_dir(
        Path::new(DIR).join("log"),
        vec![file("development.log", 60)],
    );
    fs.insert_dir(
        Path::new(DIR).join(".git"),
        vec![dir("refs"), file("HEAD", 8)],
    );
    fs.insert_dir(
        Path::new(DIR).join(".git").join("refs"),
        vec![file("master", 4)],
    );
    fs.insert_dir(OTHER, vec![dir("only_dir"), file("only_file.txt", 1)]);
    fs.insert_dir(
        Path::new(OTHER).join("only_dir"),
        vec![file("inside_other.txt", 2)],
    );

    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::new(FakeShell::default()), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load root", loaded(DIR));
    cx.simulate_resize(size(px(width), px(650.)));
    settle(cx);
    (ws, view, fs, cx)
}

/// Bottom-left pane filter box live-filters the current folder, keeps its item-count placeholder
/// up to date, supports clear button / Escape / Down / Enter, and never pops the top search panel.
#[gpui::test]
fn pane_filter_live_filters_current_folder_and_supports_clear_and_keys(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);

    assert!(cx.debug_bounds("pane-filter-group").is_some());
    assert!(cx.debug_bounds("pane-filter-box").is_some());
    assert!(cx.debug_bounds("footer-toggle-subfolders").is_some());
    assert!(cx.debug_bounds("pane-filter-clear").is_none());

    // Dynamic placeholder reflects current folder's 5 visible items (2 dirs + 3 files).
    let placeholder = view.read_with(cx, |v, cx| {
        v.footer.filter_input.read(cx).placeholder_text().to_owned()
    });
    assert_eq!(placeholder, "Filter 5 items");

    // Clicking the bottom-left filter box focuses it without opening the top search panel.
    click_sel(cx, "pane-filter-box");
    assert!(cx.debug_bounds("search-panel").is_none());
    cx.simulate_input("alpha");
    settle(cx);

    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((1, 1)));
    assert!(cx.debug_bounds("pane-filter-clear").is_some());

    // Down in the bottom-left filter box moves keyboard focus to the file list.
    cx.simulate_keystrokes("down");
    settle(cx);
    let list_focused = view.read_with(cx, gpui::Focusable::focus_handle);
    assert!(cx.update(|window, _| list_focused.is_focused(window)));

    // Clicking clear button restores all 5 items and hides the clear button.
    click_sel(cx, "pane-filter-clear");
    assert_eq!(visible_names(cx, &view).len(), 5);
    assert!(cx.debug_bounds("pane-filter-clear").is_none());

    // Escape inside the pane filter clears it and returns focus to the file list.
    cx.dispatch_action(FocusPaneFilter);
    cx.run_until_parked();
    cx.simulate_input("gamma");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["gamma.rs"]);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(visible_names(cx, &view).len(), 5);
    assert!(cx.update(|window, _| list_focused.is_focused(window)));

    // Escape from the file list clears an active pane filter before clearing selection.
    cx.dispatch_action(FocusPaneFilter);
    cx.run_until_parked();
    cx.simulate_input("beta");
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["beta.txt"]);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(visible_names(cx, &view).len(), 5);
}

/// Toggle Subfolders dynamically streams all subfolder folders and files into the current pane,
/// updates placeholder and footer category counts, renders inline `› parent` crumbs on nested
/// rows, and toggles cleanly via both button click and `Ctrl+E`.
#[gpui::test]
fn toggle_subfolders_streams_nested_items_with_inline_crumbs_and_dynamic_counts(
    cx: &mut TestAppContext,
) {
    #[cfg(windows)]
    const NESTED_LOG_SEL: &str = r"subpath:log\development.log";
    #[cfg(not(windows))]
    const NESTED_LOG_SEL: &str = "subpath:log/development.log";
    #[cfg(windows)]
    const DEEP_LEAF_SEL: &str = r"subpath:alpha_dir\deep\leaf.rs";
    #[cfg(not(windows))]
    const DEEP_LEAF_SEL: &str = "subpath:alpha_dir/deep/leaf.rs";

    let (_ws, view, fs, cx) = open_tree(cx, 1200.);
    screen::connect(cx);
    let initial_reads = fs.read_dir_calls();

    // Initially OFF: 5 root items, a11y toggled = False.
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    let a11y_subfolders_toggled = |cx: &mut VisualTestContext| -> Option<String> {
        screen::Screen::read(cx)
            .in_order()
            .into_iter()
            .find(|n| n.label().contains("Toggle subfolders"))
            .and_then(|n| n.json()["aria"]["toggled"].as_str().map(str::to_owned))
    };
    assert_eq!(a11y_subfolders_toggled(cx).as_deref(), Some("False"));

    // Click Toggle Subfolders button: stays in normal Details view (not search.mode) and streams
    // 5 root + 4 nested (deep, nested.txt, leaf.rs, development.log) = 9 items total.
    click_sel(cx, "footer-toggle-subfolders");
    wait_until(cx, &view, "subfolders scan done", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    settle(cx);

    assert!(!view.read_with(cx, |v, _| v.search.mode));
    assert!(
        cx.debug_bounds("footer-view-mode").is_some(),
        "view mode trigger stays available in flattened subfolders view"
    );
    assert_eq!(a11y_subfolders_toggled(cx).as_deref(), Some("True"));

    // Root directory was reused from model.entries (only 3 visible subfolders scanned: alpha_dir,
    // alpha_dir/deep, log; hidden .git is skipped).
    assert_eq!(fs.read_dir_calls() - initial_reads, 3);

    // Dynamic placeholder and footer counts reflect all 9 items (3 folders, 6 files).
    let placeholder = view.read_with(cx, |v, cx| {
        v.footer.filter_input.read(cx).placeholder_text().to_owned()
    });
    assert_eq!(placeholder, "Filter 9 items");
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((3, 6)));

    // Nested items show inline relative-path crumbs (`subpath:<rel>`), root items do not.
    assert!(cx.debug_bounds(NESTED_LOG_SEL).is_some());
    assert!(cx.debug_bounds(DEEP_LEAF_SEL).is_some());
    assert!(cx.debug_bounds("subpath:alpha.txt").is_none());

    // Toggle OFF via `Ctrl+E` (ToggleSubfolders action) restores the 5 root items and placeholder.
    cx.dispatch_action(ToggleSubfolders);
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    assert_eq!(visible_names(cx, &view).len(), 5);
    assert_eq!(view.read_with(cx, |v, _| v.category_counts()), Some((2, 3)));
    let placeholder = view.read_with(cx, |v, cx| {
        v.footer.filter_input.read(cx).placeholder_text().to_owned()
    });
    assert_eq!(placeholder, "Filter 5 items");
    assert!(cx.debug_bounds(NESTED_LOG_SEL).is_none());
}

/// Pane filter + Toggle Subfolders compose cleanly with path queries, `ext:` filters, footer
/// category toggles, background re-sorting, and all view modes (Details, List, Icons, Photos).
#[gpui::test]
fn pane_filter_and_subfolders_compose_with_categories_sorting_and_views(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);

    // Enable subfolders via keyboard shortcut `ctrl-e`.
    cx.simulate_keystrokes("ctrl-e");
    wait_until(cx, &view, "subfolders ready", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    settle(cx);

    // Filter across subfolders by leaf name.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("leaf");
    settle(cx);
    assert_eq!(
        visible_names(cx, &view),
        [rel(&["alpha_dir", "deep", "leaf.rs"])]
    );

    // Path query with `/` matches nested relative paths on every OS.
    click_sel(cx, "pane-filter-clear");
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("deep/leaf");
    settle(cx);
    assert_eq!(
        visible_names(cx, &view),
        [rel(&["alpha_dir", "deep", "leaf.rs"])]
    );

    // Extension filter `ext:rs` finds both root and nested `.rs` files.
    click_sel(cx, "pane-filter-clear");
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("ext:rs");
    settle(cx);
    assert_eq!(
        visible_names(cx, &view),
        [
            "gamma.rs".to_owned(),
            rel(&["alpha_dir", "deep", "leaf.rs"])
        ]
    );

    // Clear filter and hide folders -> only the 6 files across root + subfolders remain.
    click_sel(cx, "pane-filter-clear");
    click_sel(cx, "footer-toggle-folders");
    assert_eq!(visible_names(cx, &view).len(), 6);
    assert!(view.read_with(cx, |v, _| {
        v.view()
            .is_some_and(|e| e.iter().all(|item| !item.is_dir_like()))
    }));

    // Re-sort by Size descending while Subfolders is ON -> largest file (`development.log`, 60 B)
    // comes first.
    view.update(cx, |v, cx| {
        let mut sort = v.sort;
        sort.column = SortColumn::Size;
        sort.ascending = false;
        v.set_sort(sort, cx);
    });
    wait_until(cx, &view, "subfolders resorted by size", |v| {
        v.view().and_then(|e| e.first().map(|item| item.size)) == Some(60)
    });
    let sizes: Vec<u64> = view.read_with(cx, |v, _| {
        v.view()
            .map_or_default(|e| e.iter().map(|item| item.size).collect())
    });
    assert_eq!(sizes, [60, 50, 40, 30, 20, 10]);

    // Switch across List, Icons, Photos, and back to Details cleanly while Subfolders is ON.
    cx.dispatch_action(ViewList);
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::List);
    cx.dispatch_action(ViewIcons);
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Icons);
    cx.dispatch_action(ViewPhotos);
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Photos);
    cx.dispatch_action(ViewDetails);
    settle(cx);
    assert_eq!(view.read_with(cx, |v, _| v.view_mode), ViewMode::Details);
}

/// Hidden folders (like `.git`) are skipped when `show_hidden = false` and dynamically included
/// (with hidden-ancestor tracking for dimming) when `Ctrl+H` enables hidden items.
#[gpui::test]
fn subfolders_respects_hidden_toggle_and_tracks_hidden_ancestors(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);

    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders without hidden", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    assert!(!visible_names(cx, &view).iter().any(|n| n.contains(".git")));

    // Toggle hidden ON (`Ctrl+H`): rescans and includes `.secret`, `.git`, `.git/refs`,
    // `.git/HEAD`, `.git/refs/master` (9 + 5 = 14 items).
    cx.dispatch_action(ToggleHidden);
    wait_until(cx, &view, "subfolders with hidden", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 14)
    });
    settle(cx);

    let names = visible_names(cx, &view);
    let git_head = rel(&[".git", "HEAD"]);
    let git_master = rel(&[".git", "refs", "master"]);
    assert!(names.contains(&git_head));
    assert!(names.contains(&git_master));
    let has_hidden_ancestors = view.read_with(cx, |v, _| {
        v.footer.subfolders_snapshot.as_ref().is_some_and(|s| {
            s.hidden_ancestors.contains(".git")
                && s.hidden_ancestors.contains(rel(&[".git", "refs"]).as_str())
        })
    });
    assert!(has_hidden_ancestors);
}

/// In split view, each pane has an independent bottom-left filter and Toggle Subfolders state.
#[gpui::test]
fn pane_filter_and_subfolders_are_isolated_per_pane_in_split_view(cx: &mut TestAppContext) {
    let (ws, left, _fs, cx) = open_tree(cx, 1400.);
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    cx.run_until_parked();
    let right = ws.update(cx, |ws, _| ws.pane_views()[1].clone());
    right.update(cx, |e, cx| {
        e.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &right, "right pane loaded", loaded(OTHER));
    settle(cx);

    // Enable Subfolders + filter in left pane only.
    left.update(cx, Explorer::toggle_subfolders);
    wait_until(cx, &left, "left subfolders scanned", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    left.update_in(cx, |v, window, cx| {
        let focus = v.footer.filter_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("leaf");
    settle(cx);

    assert_eq!(
        visible_names(cx, &left),
        [rel(&["alpha_dir", "deep", "leaf.rs"])]
    );
    assert!(!right.read_with(cx, |v, _| v.subfolders_active()));
    assert!(!right.read_with(cx, |v, _| v.pane_filter_active()));
    assert_eq!(visible_names(cx, &right), ["only_dir", "only_file.txt"]);
}

/// Navigating to a new folder resets both the pane filter and Toggle Subfolders, while F5
/// Refresh preserves Toggle Subfolders and picks up newly created subfolder files.
#[gpui::test]
fn navigation_resets_filter_and_subfolders_while_refresh_preserves_subfolders(
    cx: &mut TestAppContext,
) {
    let (_ws, view, fs, cx) = open_tree(cx, 1200.);

    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders scanned", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });

    // Add a new file inside `log` and press Refresh (F5) -> subfolders stays ON and picks it up.
    fs.insert_dir(
        Path::new(DIR).join("log"),
        vec![file("development.log", 60), file("fresh.log", 12)],
    );
    cx.dispatch_action(Refresh);
    wait_until(cx, &view, "subfolders refreshed", |v| {
        v.subfolders_active()
            && !v.subfolders_scanning()
            && v.view().is_some_and(|e| {
                e.iter()
                    .any(|item| *item.name == rel(&["log", "fresh.log"]))
            })
    });

    // Type a pane filter, then navigate to `OTHER` -> both filter and subfolders reset cleanly.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("fresh");
    settle(cx);
    assert_eq!(visible_names(cx, &view), [rel(&["log", "fresh.log"])]);

    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &view, "navigated to other", loaded(OTHER));
    settle(cx);

    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    assert!(!view.read_with(cx, |v, _| v.pane_filter_active()));
    assert_eq!(visible_names(cx, &view), ["only_dir", "only_file.txt"]);
}

/// Shared visibility invariant + safe interaction with Details tree, search mode, and
/// `status_chip = false`.
#[gpui::test]
fn visibility_invariant_and_system_interactions_stay_consistent(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);

    // 1. Filtering out a selected/renaming item drops it from selection and cancels inline rename.
    view.update(cx, |v, cx| {
        v.select_index(0, cx); // `alpha_dir`
    });
    settle(cx);
    cx.dispatch_action(RenameFile);
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.renaming.is_some()));

    click_sel(cx, "pane-filter-box");
    cx.simulate_input("gamma");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["gamma.rs"]);
    assert!(
        view.read_with(cx, |v, _| v.renaming.is_none()),
        "hiding renamed item via pane filter cancels inline rename"
    );
    assert!(
        view.read_with(cx, |v, _| !v.selection.contains("alpha_dir")),
        "hidden item leaves selection"
    );
    click_sel(cx, "pane-filter-clear");

    // 2. Details inline tree disables cleanly while Subfolders is ON and restores when OFF.
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.details_tree = true, cx));
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.tree_active()));
    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders on", |v| {
        v.subfolders_active() && !v.subfolders_scanning()
    });
    assert!(
        !view.read_with(cx, |v, _| v.tree_active()),
        "Details tree disables while flattened subfolders is active"
    );
    cx.dispatch_action(ToggleSubfolders);
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.tree_active()));

    // 3. Entering top-bar search mode disables pane subfolders and hides `pane-filter-group`.
    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders on before search", |v| {
        v.subfolders_active() && !v.subfolders_scanning()
    });
    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "search mode active", |v| {
        v.search.mode && v.search.results.as_ref().is_some_and(|r| !r.searching)
    });
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    assert!(cx.debug_bounds("pane-filter-group").is_none());
    cx.simulate_keystrokes("escape");
    settle(cx);

    // 4. Turning off `status_chip` clears pane filter and stops subfolders so items aren't
    // stranded hidden.
    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders on before hiding status row", |v| {
        v.subfolders_active() && !v.subfolders_scanning()
    });
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("leaf");
    settle(cx);
    assert_eq!(visible_names(cx, &view).len(), 1);

    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.status_chip = false, cx));
    });
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    assert!(!view.read_with(cx, |v, _| v.pane_filter_active()));
    assert_eq!(visible_names(cx, &view).len(), 5);
}

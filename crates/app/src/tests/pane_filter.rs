// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Bottom-left pane filter and dynamic Toggle Subfolders (`Ctrl+E`) tests (#381).

use gpui::{Bounds, Focusable as _, Modifiers, MouseButton, Pixels, px, size};

use super::*;
use crate::explorer::groups::{Grouping, Row};
use crate::explorer::scope::Scope;
use crate::explorer::{
    FocusPaneFilter, FocusPaneSubfolders, FocusSearch, OpenSelected, Refresh, RenameFile,
    ToggleHidden, ToggleSubfolders, UndoFileOp, ViewDetails, ViewIcons, ViewList, ViewMode,
    ViewPhotos,
};
use crate::settings::SettingsStore;
use crate::workspace::{CloseTab, NewTab};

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
    // Wait for initial folder-size reads to settle so read_dir counts are deterministic.
    wait_until(cx, &view, "initial folder sizes settled", |v| {
        matches!(
            v.folder_size("alpha_dir"),
            crate::explorer::FolderSize::Known { .. }
        ) && matches!(
            v.folder_size("log"),
            crate::explorer::FolderSize::Known { .. }
        )
    });
    let initial_reads = fs.read_dir_calls();
    let initial_root_reads = fs.listings_of(Path::new(DIR));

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
    assert_eq!(fs.listings_of(Path::new(DIR)), initial_root_reads);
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

    // Activate left pane so its footer is mounted, then enable Subfolders + filter in left only.
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::Activated));
    settle(cx);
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

/// Bottom-right folder/file counts show `<matched>/<total>` when filtering is active, and
/// `footer-folder-order` cycles Folders first -> Files first -> Mixed -> Folders first.
#[gpui::test]
fn filtered_ratio_counts_and_folder_sort_order_cycle_work_in_footer(cx: &mut TestAppContext) {
    use crate::explorer::CycleFolderSortOrder;
    use crate::settings::FolderOrder;

    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    screen::connect(cx);

    let a11y_label_containing = |cx: &mut VisualTestContext, needle: &str| -> Option<String> {
        screen::Screen::read(cx)
            .in_order()
            .into_iter()
            .find(|n| n.label().contains(needle))
            .map(|n| n.label().to_owned())
    };

    // Unfiltered: plain counts `2` folders, `3` files.
    assert!(a11y_label_containing(cx, "Showing 2 folders").is_some());
    assert!(a11y_label_containing(cx, "Showing 3 files").is_some());

    // Apply pane filter "alpha": ratios show `1/2` folders and `1/3` files.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("alpha");
    settle(cx);
    assert!(
        a11y_label_containing(cx, "Showing 1/2 folders").is_some(),
        "folder count shows matched/total ratio when filtered"
    );
    assert!(
        a11y_label_containing(cx, "Showing 1/3 files").is_some(),
        "file count shows matched/total ratio when filtered"
    );

    // Turning folder toggle OFF while filtered keeps the `1/2` ratio intact.
    click_sel(cx, "footer-toggle-folders");
    assert!(a11y_label_containing(cx, "Hiding 1/2 folders").is_some());
    assert!(a11y_label_containing(cx, "Showing 1/3 files").is_some());
    click_sel(cx, "footer-toggle-folders");

    // Clear filter -> back to plain counts.
    click_sel(cx, "pane-filter-clear");
    assert!(a11y_label_containing(cx, "Showing 2 folders").is_some());
    assert!(a11y_label_containing(cx, "Showing 3 files").is_some());

    // Folder sort order cycle button sits between files toggle and view-mode trigger.
    let files_btn = bounds(cx, "footer-toggle-files");
    let order_btn = bounds(cx, "footer-folder-order");
    let view_btn = bounds(cx, "footer-view-mode");
    assert!(order_btn.left() >= files_btn.right() - px(1.));
    assert!(order_btn.right() <= view_btn.left() + px(1.));

    // Initial: Folders first (`alpha_dir`, `log`, `alpha.txt`, `beta.txt`, `gamma.rs`).
    assert_eq!(
        visible_names(cx, &view),
        ["alpha_dir", "log", "alpha.txt", "beta.txt", "gamma.rs"]
    );
    assert!(a11y_label_containing(cx, "Folders first, then files.").is_some());

    // Click 1 -> Files first (`alpha.txt`, `beta.txt`, `gamma.rs`, `alpha_dir`, `log`).
    click_sel(cx, "footer-folder-order");
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::FilesFirst
    );
    assert_eq!(
        visible_names(cx, &view),
        ["alpha.txt", "beta.txt", "gamma.rs", "alpha_dir", "log"]
    );
    assert!(a11y_label_containing(cx, "Files first, then folders.").is_some());

    // Click 2 -> Mixed (`alpha.txt`, `alpha_dir`, `beta.txt`, `gamma.rs`, `log`).
    click_sel(cx, "footer-folder-order");
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::Mixed
    );
    assert_eq!(
        visible_names(cx, &view),
        ["alpha.txt", "alpha_dir", "beta.txt", "gamma.rs", "log"]
    );
    assert!(a11y_label_containing(cx, "Files and folders mixed.").is_some());

    // Command action cycles back to Folders first (AlwaysFirst).
    cx.dispatch_action(CycleFolderSortOrder);
    settle(cx);
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::AlwaysFirst
    );
    assert_eq!(
        visible_names(cx, &view),
        ["alpha_dir", "log", "alpha.txt", "beta.txt", "gamma.rs"]
    );
}

/// Bottom-left filter action bar buttons:
/// - Pin (`footer-filter-pin`) toggles resetting vs retaining the filter across folder navigation.
/// - Apply (`footer-filter-apply` / `Shift+Enter`) commits the filter and returns focus to the
///   list; editing again + Escape/Revert restores the applied filter; clicking Remove while
///   unfocused clears it completely.
/// - Activate (`footer-filter-activate`) opens the selected/cursor item (e.g. navigates into a
///   matched folder).
#[gpui::test]
fn filter_bar_pin_apply_revert_and_activate_buttons_match_parity(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    let list_focus = view.read_with(cx, gpui::Focusable::focus_handle);

    // Initially empty: only filter box + Toggle Subfolders are shown; action buttons are hidden.
    assert!(cx.debug_bounds("footer-filter-pin").is_none());
    assert!(cx.debug_bounds("footer-filter-apply").is_none());
    assert!(cx.debug_bounds("footer-filter-activate").is_none());
    assert!(cx.debug_bounds("pane-filter-clear").is_none());

    // Focus filter and type "alpha": all 4 filter action buttons appear.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("alpha");
    settle(cx);
    assert!(cx.debug_bounds("footer-filter-pin").is_some());
    assert!(cx.debug_bounds("footer-filter-apply").is_some());
    assert!(cx.debug_bounds("footer-filter-activate").is_some());
    assert!(cx.debug_bounds("pane-filter-clear").is_some());

    // Click Apply (`✓`): filter stays active ("alpha"), focus moves to list, edit-only buttons
    // (`✓` and `↵`) hide while pin and remove (`×`) stay visible.
    click_sel(cx, "footer-filter-apply");
    assert!(cx.update(|window, _| list_focus.is_focused(window)));
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);
    assert!(cx.debug_bounds("footer-filter-apply").is_none());
    assert!(cx.debug_bounds("footer-filter-activate").is_none());
    assert!(cx.debug_bounds("footer-filter-pin").is_some());
    assert!(cx.debug_bounds("pane-filter-clear").is_some());

    // Focus filter again, edit to "alpha.txt", then click Revert (`×` while focused) -> reverts
    // back to the applied filter "alpha" and returns focus to the list.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input(".txt");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha.txt"]);
    click_sel(cx, "pane-filter-clear");
    assert!(cx.update(|window, _| list_focus.is_focused(window)));
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);

    // Click Remove (`×` while unfocused) -> clears the applied filter completely.
    click_sel(cx, "pane-filter-clear");
    assert_eq!(visible_names(cx, &view).len(), 5);
    assert!(cx.debug_bounds("footer-filter-pin").is_none());

    // Pin ON (`footer-filter-pin`): filter "only" is retained when navigating to `OTHER`.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("only");
    settle(cx);
    click_sel(cx, "footer-filter-pin");
    assert!(view.read_with(cx, |v, _| v.footer.keep_filter_on_nav));

    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &view, "navigated with retained filter", loaded(OTHER));
    settle(cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.footer.filter_text.clone()),
        "only"
    );
    assert_eq!(visible_names(cx, &view), ["only_dir", "only_file.txt"]);

    // Turn pin OFF, filter to "only_dir", and click Activate (`↵`) -> opens `only_dir` and resets
    // the filter on folder change!
    click_sel(cx, "footer-filter-pin");
    assert!(!view.read_with(cx, |v, _| v.footer.keep_filter_on_nav));
    click_sel(cx, "pane-filter-clear");
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("only_dir");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["only_dir"]);
    click_sel(cx, "footer-filter-activate");
    let target = Path::new(OTHER).join("only_dir");
    let target_str = target.to_string_lossy().into_owned();
    wait_until(cx, &view, "activated matched folder", loaded(&target_str));
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["inside_other.txt"]);
    assert!(!view.read_with(cx, |v, _| v.pane_filter_active()));
}

/// FilePilot-style pane filter hotkeys:
/// - `Ctrl+F` focuses the bottom-left pane filter and selects existing text.
/// - `Ctrl+Shift+F` always sets subfolders to `true` (never toggles off) and focuses the pane
///   filter with its text selected.
#[gpui::test]
fn ctrl_f_and_ctrl_shift_f_control_pane_filter_and_always_enable_subfolders(
    cx: &mut TestAppContext,
) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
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

    // Initially subfolders is OFF and top search popup is closed.
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    assert!(cx.debug_bounds("search-panel").is_none());

    // Ctrl+F enters the bottom-left pane filter without turning subfolders on or opening popup.
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    assert!(pane_filter_focused(cx));
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    assert!(cx.debug_bounds("search-panel").is_none());
    cx.simulate_input("alpha");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);

    // Move back to list, then Ctrl+F again: focuses pane filter and selects existing text.
    cx.simulate_keystrokes("down");
    settle(cx);
    assert!(!pane_filter_focused(cx));
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    assert!(pane_filter_focused(cx));
    assert_eq!(
        view.read_with(cx, |v, cx| v.footer.filter_input.read(cx).selection()),
        0..5
    );

    // Ctrl+Shift+F turns subfolders ON and selects existing text in the pane filter.
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-f");
    wait_until(cx, &view, "subfolders scan done", |v| {
        v.subfolders_active() && !v.subfolders_scanning()
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.footer.subfolders_on));
    assert!(pane_filter_focused(cx));
    assert_eq!(
        view.read_with(cx, |v, cx| v.footer.filter_input.read(cx).selection()),
        0..5
    );
    cx.simulate_input("leaf");
    settle(cx);
    assert_eq!(
        visible_names(cx, &view),
        [rel(&["alpha_dir", "deep", "leaf.rs"])]
    );

    // Pressing Ctrl+Shift+F AGAIN while subfolders is already ON keeps it ON (never toggles off)
    // and selects the current filter text ready for a new query.
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("ctrl-shift-f");
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.footer.subfolders_on),
        "Ctrl+Shift+F must always keep subfolders true"
    );
    assert!(pane_filter_focused(cx));
    assert_eq!(
        view.read_with(cx, |v, cx| v.footer.filter_input.read(cx).selection()),
        0..4
    );
    cx.simulate_input("development");
    settle(cx);
    assert_eq!(visible_names(cx, &view), [rel(&["log", "development.log"])]);
}

/// Top bar search input is removed; `Alt+Shift+F` opens the reused search popup with an embedded
/// search text input that is automatically focused and selected.
#[gpui::test]
fn alt_shift_f_opens_popup_search_with_auto_selected_input_and_no_top_bar(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    let popup_input_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.read(cx)
                .filter_input_for_test()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    };

    // No top bar search input at rest.
    assert!(cx.debug_bounds("filter-box").is_none());
    assert!(cx.debug_bounds("search-panel").is_none());

    // Alt+Shift+F opens the popup with the search input inside it, automatically focused.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    let panel = bounds(cx, "search-panel");
    let input_box = bounds(cx, "filter-box");
    assert!(panel.contains(&input_box.center()));
    assert!(popup_input_focused(cx));
    assert!(cx.debug_bounds("scope-group").is_some());

    // Typing filters live while keeping the popup open.
    cx.simulate_input("alpha");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);
    assert!(cx.debug_bounds("search-panel").is_some());

    // Down dismisses the popup while keeping the active query; reopening via Alt+Shift+F
    // automatically selects all existing text in the popup input.
    cx.simulate_keystrokes("down");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(!popup_input_focused(cx));
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);

    cx.simulate_keystrokes("alt-f");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_some());
    assert!(popup_input_focused(cx));
    assert_eq!(
        view.read_with(cx, |v, cx| v.filter_input_for_test().read(cx).selection()),
        0..5
    );
    // Typing replaces the auto-selected text.
    cx.simulate_input("gamma");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["gamma.rs"]);

    // Escape clears the query, closes the popup, and returns focus to the list.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(!popup_input_focused(cx));
    assert_eq!(visible_names(cx, &view).len(), 5);
}

/// Pressing Enter in the `Alt+F` popup search closes the popup, focuses the pane list, and
/// selects the first match (when any exists) WITHOUT automatically opening or navigating into it.
/// Pressing Escape clears the search filter.
#[gpui::test]
#[expect(
    clippy::too_many_lines,
    reason = "covers folder, file, empty, Escape, and Subfolders Alt+F search Enter scenarios in one flow"
)]
fn alt_f_search_enter_selects_first_result_without_opening_and_esc_clears(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![
            dir("alpha_dir"),
            dir("log"),
            file("alpha.txt", 10),
            file("beta.txt", 20),
            file("gamma.rs", 30),
        ],
    );
    fs.insert_dir(
        Path::new(DIR).join("alpha_dir"),
        vec![file("nested.txt", 40)],
    );
    fs.insert_dir(
        Path::new(DIR).join("log"),
        vec![file("development.log", 60)],
    );
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load root", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    let list_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.focus_handle(cx).is_focused(window))
    };

    // 1. Folder match first ("alpha" -> ["alpha_dir", "alpha.txt"]): Enter selects "alpha_dir"
    //    in the current pane without navigating into it.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_input("alpha");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha_dir", "alpha.txt"]);

    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("search-panel").is_none(),
        "Enter dismisses the Alt+F search popup"
    );
    assert!(list_focused(cx), "Enter returns focus to the pane list");
    assert_eq!(
        view.read_with(cx, |v, _| v.current_path().map(Path::to_path_buf)),
        Some(PathBuf::from(DIR)),
        "Enter in Alt+F search must NOT navigate into the first matching folder"
    );
    assert!(
        shell.opened.lock().is_empty(),
        "Enter in Alt+F search must NOT launch any file"
    );
    assert_eq!(
        view.read_with(cx, |v, _| selected_names(v)),
        ["alpha_dir"],
        "Enter in Alt+F search must select the first matching result"
    );

    // Pressing Escape clears the filter and restores all items.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(visible_names(cx, &view).len(), 5);

    // 2. File match first ("gamma" -> ["gamma.rs"]): Enter selects "gamma.rs" without opening it.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_input("gamma");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["gamma.rs"]);

    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(list_focused(cx));
    assert!(
        shell.opened.lock().is_empty(),
        "Enter in Alt+F search must NOT open the first matching file"
    );
    assert_eq!(
        view.read_with(cx, |v, _| selected_names(v)),
        ["gamma.rs"],
        "Enter in Alt+F search must select the first matching file"
    );

    // A second Enter (now in the list) opens the selected file as usual.
    cx.simulate_keystrokes("enter");
    let expected = PathBuf::from(DIR).join("gamma.rs");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !shell.opened.lock().contains(&expected) {
        assert!(Instant::now() < deadline, "second Enter should open file");
        std::thread::sleep(Duration::from_millis(5));
    }
    shell.opened.lock().clear();

    // 3. Zero matches: Enter closes popup, focuses list, selects nothing, opens nothing.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_input("zzz_no_match");
    settle(cx);
    assert!(visible_names(cx, &view).is_empty());
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(list_focused(cx));
    assert!(view.read_with(cx, |v, _| selected_names(v)).is_empty());
    assert!(shell.opened.lock().is_empty());

    // 4. Escape directly inside Alt+F popup clears the filter and closes the popup.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_input("beta");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["beta.txt"]);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(list_focused(cx));
    assert_eq!(visible_names(cx, &view).len(), 5);

    // 5. Subfolders search mode: Enter selects the first search hit without opening it.
    cx.simulate_keystrokes("alt-f");
    settle(cx);
    cx.simulate_keystrokes("alt-down right");
    settle(cx);
    cx.simulate_input("nested");
    wait_until(cx, &view, "subfolders hit", |v| {
        v.search.mode
            && v.search
                .results
                .as_ref()
                .is_some_and(|r| !r.hits.is_empty())
    });
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(list_focused(cx));
    assert_eq!(
        view.read_with(cx, |v, _| v.search.cursor),
        Some(0),
        "Enter in Subfolders search selects the first hit"
    );
    assert!(
        shell.opened.lock().is_empty(),
        "Enter in Subfolders search must NOT open the first hit"
    );
}

/// Wires `FakeShell` operations onto `FakeFs` without emitting watcher events on nested folders,
/// matching real Windows behavior where only the root folder is watched.
fn wire_nested_disk_shell(fs: &Arc<FakeFs>) -> Arc<FakeShell> {
    let shell = Arc::new(FakeShell::default());
    *shell.disk.lock() = Some(Arc::clone(fs));
    let op_fs = Arc::clone(fs);
    *shell.on_op.lock() = Some(Box::new(move |op| {
        use arke_core::Fs as _;
        match op {
            FileOp::Rename { path, new_name } => {
                let to = path.with_file_name(new_name);
                if let Ok(entry) = op_fs.stat(path) {
                    if entry.is_dir_like() {
                        op_fs.rename_dir(path, &to);
                    } else if let Some(parent) = path.parent() {
                        let old_leaf = path.file_name().unwrap().to_string_lossy().into_owned();
                        op_fs.remove(parent, &old_leaf);
                        op_fs.add_entry(parent, entry.renamed(new_name));
                    }
                }
            }
            FileOp::Delete { paths, recycle } => {
                for path in paths {
                    if let (Some(parent), Some(leaf)) = (path.parent(), path.file_name()) {
                        let leaf = leaf.to_string_lossy().into_owned();
                        if *recycle
                            && let Ok(entry) = op_fs.stat(path)
                            && !entry.is_dir_like()
                        {
                            op_fs.add_entry(Path::new(r"C:\$Recycle.Bin"), entry.renamed(&leaf));
                        }
                        op_fs.remove(parent, &leaf);
                    }
                }
            }
            FileOp::Copy { sources, dest } => {
                for src in sources {
                    if let (Ok(entry), Some(leaf)) = (op_fs.stat(src), src.file_name()) {
                        let leaf = leaf.to_string_lossy().into_owned();
                        op_fs.add_entry(dest, entry.renamed(&leaf));
                    }
                }
            }
            FileOp::NewFolder { parent, name } => {
                op_fs.insert_dir(parent.join(name), Vec::new());
            }
            FileOp::NewFile { parent, name } => {
                op_fs.add_file(parent, name, 0);
            }
            _ => {}
        }
    }));
    shell
}

/// File operations on nested entries in flattened subfolder mode reflect immediately without
/// manual refresh: inline rename (old row replaced, selection follows), delete + Ctrl+Z undo,
/// copy/paste into a nested subfolder, and Enter to open a nested file.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "uses Windows Recycle Bin path in FakeShell")]
fn nested_file_ops_in_subfolders_mode_rename_delete_undo_paste_and_open(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        DIR,
        vec![dir("alpha_dir"), dir("log"), file("alpha.txt", 10)],
    );
    fs.insert_dir(
        Path::new(DIR).join("alpha_dir"),
        vec![file("nested.txt", 40)],
    );
    fs.insert_dir(
        Path::new(DIR).join("log"),
        vec![file("development.log", 60)],
    );
    let shell = wire_nested_disk_shell(&fs);
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load root", loaded(DIR));
    cx.simulate_resize(size(px(1200.), px(650.)));
    settle(cx);

    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders loaded", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 5)
    });
    settle(cx);

    // 1. Inline rename of nested file `alpha_dir\nested.txt` -> `renamed.txt`.
    let nested_old = rel(&["alpha_dir", "nested.txt"]);
    let nested_new = rel(&["alpha_dir", "renamed.txt"]);
    let nested_ix = visible_names(cx, &view)
        .iter()
        .position(|n| n == &nested_old)
        .expect("nested.txt visible");
    view.update(cx, |v, cx| v.select_index(nested_ix, cx));
    settle(cx);
    cx.dispatch_action(RenameFile);
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.renaming.is_some()));
    cx.simulate_input("renamed");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "nested rename reflected", |v| {
        v.view().is_some_and(|e| {
            e.iter().any(|item| *item.name == *nested_new)
                && !e.iter().any(|item| *item.name == *nested_old)
        })
    });
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.selection.contains(&nested_new)),
        "selection follows renamed nested file"
    );

    // 2. Delete nested file + Ctrl+Z undo restores it automatically in subfolder mode.
    cx.dispatch_action(DeleteFiles);
    wait_until(cx, &view, "nested delete reflected", |v| {
        v.running.count() == 0
            && v.view()
                .is_some_and(|e| !e.iter().any(|item| *item.name == *nested_new))
    });
    cx.dispatch_action(UndoFileOp);
    wait_until(cx, &view, "nested undo reflected", |v| {
        v.running.count() == 0
            && v.view()
                .is_some_and(|e| e.iter().any(|item| *item.name == *nested_new))
    });
    settle(cx);
    assert!(
        view.read_with(cx, |v, _| v.selection.contains(&nested_new)),
        "selection follows undone nested file"
    );

    // 3. Copy root `alpha.txt` and paste into nested folder `alpha_dir`.
    let alpha_ix = visible_names(cx, &view)
        .iter()
        .position(|n| n == "alpha.txt")
        .expect("alpha.txt visible");
    view.update(cx, |v, cx| v.select_index(alpha_ix, cx));
    settle(cx);
    cx.simulate_keystrokes("ctrl-c");
    wait_shell("clipboard populated", || shell.clipboard().is_some());
    view.update(cx, |v, cx| {
        v.paste_into(Path::new(DIR).join("alpha_dir"), cx);
    });
    let pasted_rel = rel(&["alpha_dir", "alpha.txt"]);
    wait_until(cx, &view, "nested paste reflected", |v| {
        v.running.count() == 0
            && v.view()
                .is_some_and(|e| e.iter().any(|item| *item.name == *pasted_rel))
    });
    // Unaffected nested sibling in `log` stayed intact.
    assert!(visible_names(cx, &view).contains(&rel(&["log", "development.log"])));

    // 4. Enter opens a nested file using its full path.
    let log_rel = rel(&["log", "development.log"]);
    let log_ix = visible_names(cx, &view)
        .iter()
        .position(|n| n == &log_rel)
        .expect("development.log visible");
    view.update(cx, |v, cx| v.select_index(log_ix, cx));
    settle(cx);
    cx.dispatch_action(OpenSelected);
    let expected_open = Path::new(DIR).join("log").join("development.log");
    wait_shell("nested file opened", || {
        shell.opened.lock().contains(&expected_open)
    });
}

/// Root folder watcher delta while subfolders is ON patches the root change in place without
/// collapsing existing nested rows or dropping selection on a nested item.
#[gpui::test]
fn root_watcher_delta_preserves_nested_rows_and_selection_in_subfolders_mode(
    cx: &mut TestAppContext,
) {
    let (_ws, view, fs, cx) = open_tree(cx, 1200.);

    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders loaded", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    settle(cx);

    // Select a deeply nested file.
    let leaf_rel = rel(&["alpha_dir", "deep", "leaf.rs"]);
    let leaf_ix = visible_names(cx, &view)
        .iter()
        .position(|n| n == &leaf_rel)
        .expect("leaf.rs visible");
    view.update(cx, |v, cx| v.select_index(leaf_ix, cx));
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.selection.contains(&leaf_rel)));

    // Simulate a root watcher delta adding a root file and a brand-new root subfolder.
    fs.add_file(Path::new(DIR), "watched_new.txt", 15);
    fs.insert_dir(
        Path::new(DIR).join("watched_sub"),
        vec![file("inside_new.txt", 25)],
    );
    fs.emit_changed(Path::new(DIR), &["watched_new.txt", "watched_sub"]);

    let inside_new = rel(&["watched_sub", "inside_new.txt"]);
    wait_until(cx, &view, "root delta and new subfolder reflected", |v| {
        v.view().is_some_and(|e| {
            e.iter().any(|item| &*item.name == "watched_new.txt")
                && e.iter().any(|item| *item.name == *inside_new)
        })
    });
    settle(cx);

    // Nested rows and selection on the deeply nested file survived completely intact.
    let names = visible_names(cx, &view);
    assert!(names.contains(&leaf_rel), "{names:?}");
    assert!(
        names.contains(&rel(&["log", "development.log"])),
        "{names:?}"
    );
    assert!(
        view.read_with(cx, |v, _| v.selection.contains(&leaf_rel)),
        "selection on nested item survived root watcher delta"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v
            .cursor
            .and_then(|ix| v.view()?.get(ix).map(|e| e.name.to_string()))),
        Some(leaf_rel)
    );
}

/// Changing grouping (`pick_grouping`) and view mode while subfolders is ON forwards the
/// effective `SortSpec` to `SubfolderService` and keeps group headers and rows in sync.
#[gpui::test]
fn changing_grouping_and_view_mode_keeps_subfolders_sorted_and_headers_in_sync(
    cx: &mut TestAppContext,
) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);

    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders loaded", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    settle(cx);

    // Enable grouping by Name (folders join letters): nested items must group under their leaf
    // letter (e.g. `alpha_dir\nested.txt` under "N", `log\development.log` under "D").
    let by_name = Grouping {
        on: true,
        by: Some(SortColumn::Name),
        folders_own: false,
    };
    view.update(cx, |v, cx| v.pick_grouping(by_name, cx));
    wait_until(cx, &view, "subfolders sorted for Name grouping", |v| {
        v.footer
            .subfolders_snapshot
            .as_ref()
            .is_some_and(|s| s.sorted_by == v.list_sort())
    });
    settle(cx);

    view.read_with(cx, |v, _| {
        let entries = v.view().expect("view present");
        let groups = v.groups().expect("groups active in Details view");
        let mut current_label = String::new();
        let mut saw_nested_under_n = false;
        let mut saw_dev_under_d = false;
        for row in &groups.rows {
            match row {
                Row::Header { label, .. } => current_label = label.to_string(),
                Row::Item(ix) => {
                    let entry = &entries[*ix];
                    let leaf = arke_core::tree::leaf(&entry.name);
                    let expected = leaf
                        .chars()
                        .next()
                        .unwrap()
                        .to_ascii_uppercase()
                        .to_string();
                    assert_eq!(
                        current_label, expected,
                        "entry {} should sit under header {expected}, found {current_label}",
                        entry.name
                    );
                    if *entry.name == rel(&["alpha_dir", "nested.txt"]) && current_label == "N" {
                        saw_nested_under_n = true;
                    }
                    if *entry.name == rel(&["log", "development.log"]) && current_label == "D" {
                        saw_dev_under_d = true;
                    }
                }
            }
        }
        assert!(saw_nested_under_n, "nested.txt grouped under N");
        assert!(saw_dev_under_d, "development.log grouped under D");
    });

    // Switch grouping to Size -> subfolder sort updates and group headers stay in sync.
    let by_size = Grouping {
        on: true,
        by: Some(SortColumn::Size),
        folders_own: true,
    };
    view.update(cx, |v, cx| v.pick_grouping(by_size, cx));
    wait_until(cx, &view, "subfolders sorted for Size grouping", |v| {
        v.footer
            .subfolders_snapshot
            .as_ref()
            .is_some_and(|s| s.sorted_by == v.list_sort() && s.sorted_by.group.is_some())
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.groups().is_some()));

    // Switch to List view (which drops grouping from `list_sort`) -> subfolder sort follows.
    cx.dispatch_action(ViewList);
    wait_until(cx, &view, "subfolders re-sorted for List view", |v| {
        v.view_mode == ViewMode::List
            && v.footer
                .subfolders_snapshot
                .as_ref()
                .is_some_and(|s| s.sorted_by == v.list_sort() && s.sorted_by.group.is_none())
    });

    // Switch to Icons view (which re-applies grouping) -> subfolder sort and grid_groups sync.
    cx.dispatch_action(ViewIcons);
    wait_until(cx, &view, "subfolders re-sorted for Icons view", |v| {
        v.view_mode == ViewMode::Icons
            && v.footer
                .subfolders_snapshot
                .as_ref()
                .is_some_and(|s| s.sorted_by == v.list_sort() && s.sorted_by.group.is_some())
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.grid_groups().is_some()));
}

/// Mid-scan cancellation works cleanly on entering search mode, toggling hidden items (`Ctrl+H`),
/// and closing a tab while a subfolder scan is blocked in flight.
#[gpui::test]
fn mid_scan_cancellation_on_search_mode_toggle_hidden_and_tab_close(cx: &mut TestAppContext) {
    let (ws, view, fs, cx) = open_tree(cx, 1200.);
    let deep = Path::new(DIR).join("alpha_dir").join("deep");

    // 1. Entering search mode mid-scan cancels the active subfolder scan cleanly.
    fs.hang(&deep);
    cx.dispatch_action(ToggleSubfolders);
    wait_until(
        cx,
        &view,
        "subfolders scanning",
        Explorer::subfolders_scanning,
    );
    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("alpha");
    wait_until(cx, &view, "entered search mode", |v| v.search.mode);
    assert!(!view.read_with(cx, |v, _| v.footer.subfolders_on));
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    fs.release(&deep);
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.footer.subfolders_on));
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
    cx.simulate_keystrokes("escape");
    settle(cx);

    // 2. Ctrl+H mid-scan bumps generation and finishes cleanly with hidden items included.
    fs.hang(&deep);
    cx.dispatch_action(ToggleSubfolders);
    wait_until(
        cx,
        &view,
        "subfolders scanning before Ctrl+H",
        Explorer::subfolders_scanning,
    );
    let gen_before = view.read_with(cx, |v, _| v.footer.subfolders_service.current_gen());
    cx.dispatch_action(ToggleHidden);
    wait_until(cx, &view, "Ctrl+H restarted generation", |v| {
        v.footer.subfolders_service.current_gen() > gen_before
    });
    fs.release(&deep);
    wait_until(cx, &view, "Ctrl+H scan finished with hidden", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 14)
    });
    cx.dispatch_action(ToggleSubfolders);
    settle(cx);

    // 3. Closing a tab mid-scan stops and drops SubfolderService so the walker does not continue
    // descending into child directories after the hung folder is released.
    let after_deep = deep.join("after_deep");
    fs.insert_dir(&after_deep, vec![file("never_scanned.txt", 1)]);
    cx.dispatch_action(NewTab);
    cx.run_until_parked();
    let tab2 = ws.update(cx, |ws, _| ws.active_view().clone());
    let tab2_weak = tab2.downgrade();
    tab2.update(cx, |v, cx| v.navigate(PathBuf::from(DIR), NavKind::New, cx));
    wait_until(cx, &tab2, "tab2 loaded", loaded(DIR));
    let deep_reads_before = fs.listings_of(&deep);
    fs.hang(&deep);
    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &tab2, "tab2 scanning", |v| {
        v.subfolders_scanning() && fs.listings_of(&deep) > deep_reads_before
    });
    drop(tab2);
    cx.dispatch_action(CloseTab);
    settle(cx);
    assert!(
        tab2_weak.upgrade().is_none(),
        "closed tab Explorer dropped and stopped its SubfolderService"
    );
    fs.release(&deep);
    settle(cx);
    assert_eq!(
        fs.listings_of(&after_deep),
        0,
        "cancelled walker must not descend further after tab close"
    );
}

/// When `status_chip = false`, `Ctrl+F` falls back to the search popup, `Ctrl+Shift+F` opens the
/// search popup in `Subfolders` scope, and `Ctrl+E` refuses to enable hidden subfolders.
#[gpui::test]
fn status_chip_false_falls_back_hotkeys_to_search_popup_and_blocks_subfolders(
    cx: &mut TestAppContext,
) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.status_chip = false, cx));
    });
    settle(cx);

    let popup_input_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.read(cx)
                .filter_input_for_test()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    };

    assert!(cx.debug_bounds("status-row").is_none());
    assert!(cx.debug_bounds("pane-filter-group").is_none());

    // Ctrl+F falls back to opening the search popup.
    cx.dispatch_action(FocusPaneFilter);
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_some());
    assert!(popup_input_focused(cx));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());

    // Ctrl+Shift+F falls back to opening the search popup in Subfolders scope.
    cx.dispatch_action(FocusPaneSubfolders);
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_some());
    assert!(popup_input_focused(cx));
    assert_eq!(view.read_with(cx, |v, _| v.scope()), Scope::Subfolders);
    assert!(!view.read_with(cx, |v, _| v.footer.subfolders_on));
    cx.simulate_keystrokes("escape");
    settle(cx);

    // Ctrl+E does not enable invisible subfolders when status_chip is false.
    cx.dispatch_action(ToggleSubfolders);
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.footer.subfolders_on));
    assert!(!view.read_with(cx, |v, _| v.subfolders_active()));
}

/// Visible footer status indicators (drawn bounds and text, not just a11y) appear for subfolders
/// scanning, truncation cap, and explicit "Show folder size", while staying clean at idle rest
/// and prioritizing selection summary when items are selected.
#[gpui::test]
fn visible_footer_status_indicators_for_scanning_truncation_and_folder_size(
    cx: &mut TestAppContext,
) {
    let (_ws, view, fs, cx) = open_tree(cx, 1200.);
    let deep = Path::new(DIR).join("alpha_dir").join("deep");

    // Idle rest: clean footer with no visible status-row-info.
    assert!(cx.debug_bounds("status-row-info").is_none());
    assert!(view.read_with(cx, |v, cx| v.footer_status_info(cx).is_empty()));

    // 1. Subfolders scanning indicator is drawn visibly while scan is in flight.
    fs.hang(&deep);
    click_sel(cx, "footer-toggle-subfolders");
    wait_until(
        cx,
        &view,
        "subfolders scanning",
        Explorer::subfolders_scanning,
    );
    settle(cx);
    assert!(
        cx.debug_bounds("status-row-info").is_some(),
        "Scanning subfolders indicator must be visibly drawn"
    );
    assert!(
        view.read_with(cx, Explorer::footer_status_info)
            .contains(&*t!("footer.subfolders_scanning"))
    );

    fs.release(&deep);
    wait_until(cx, &view, "subfolders scan done", |v| {
        v.subfolders_active() && !v.subfolders_scanning()
    });
    settle(cx);
    // Clean again once scanning finishes without truncation.
    assert!(cx.debug_bounds("status-row-info").is_none());

    // 2. Truncated cap indicator is drawn visibly when the snapshot hits its cap.
    view.update(cx, |v, cx| {
        let mut snap = v
            .footer
            .subfolders_snapshot
            .clone()
            .expect("snapshot present");
        snap.truncated = true;
        snap.version += 1;
        v.footer.subfolders_snapshot = Some(snap);
        cx.notify();
    });
    settle(cx);
    assert!(
        cx.debug_bounds("status-row-info").is_some(),
        "Truncated cap indicator must be visibly drawn"
    );
    assert!(
        view.read_with(cx, Explorer::footer_status_info)
            .contains(&*t!("footer.subfolders_truncated", count = "9"))
    );
    cx.dispatch_action(ToggleSubfolders);
    settle(cx);
    assert!(cx.debug_bounds("status-row-info").is_none());

    // 3. Explicit "Show folder size" is drawn visibly and yields left priority to selection.
    view.update(cx, Explorer::toggle_status_total);
    settle(cx);
    assert!(
        cx.debug_bounds("status-row-info").is_some(),
        "Explicit Show folder size must be visibly drawn"
    );
    assert!(
        view.read_with(cx, Explorer::footer_status_info)
            .contains("in files")
    );

    // Selecting a file draws selection summary to the left of the folder size indicator.
    view.update(cx, |v, cx| {
        v.selection.clear();
        v.selection.select_names([Arc::<str>::from("alpha.txt")]);
        cx.notify();
    });
    settle(cx);
    let sel_bounds = bounds(cx, "status-row-selection");
    let info_bounds = bounds(cx, "status-row-info");
    assert!(
        sel_bounds.right() <= info_bounds.left() + px(1.),
        "selection has priority before secondary status info: sel={sel_bounds:?}, info={info_bounds:?}"
    );

    // Turning folder size off hides status-row-info while keeping selection visible.
    view.update(cx, Explorer::toggle_status_total);
    settle(cx);
    assert!(cx.debug_bounds("status-row-info").is_none());
    assert!(cx.debug_bounds("status-row-selection").is_some());
}

/// Narrow window with subfolders ON and filtered `n/total` ratio counts renders cleanly without
/// overlap or clipping outside the status row.
#[gpui::test]
fn narrow_window_with_subfolders_and_ratio_counts_renders_without_overlap(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);

    cx.dispatch_action(ToggleSubfolders);
    wait_until(cx, &view, "subfolders loaded", |v| {
        v.subfolders_active() && !v.subfolders_scanning() && v.view().is_some_and(|e| e.len() == 9)
    });
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("a");
    // Blur back to the list so both the applied filter and right-side ratio counts are shown.
    cx.simulate_keystrokes("down");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.is_filtering()));

    for (width, hide_sidebar) in [(640., false), (520., false), (420., true), (340., true)] {
        cx.update(|_, cx| {
            SettingsStore::global(cx).update(cx, |s, cx| {
                s.update(
                    |st| st.sidebar_width = if hide_sidebar { 0. } else { -1. },
                    cx,
                );
            });
        });
        cx.simulate_resize(size(px(width), px(650.)));
        settle(cx);
        let row = bounds(cx, "status-row");
        let left = bounds(cx, "pane-filter-group");
        let right = bounds(cx, "pane-footer-controls");
        let toggle_sub = bounds(cx, "footer-toggle-subfolders");
        let folders = bounds(cx, "footer-toggle-folders");
        let files = bounds(cx, "footer-toggle-files");
        let view_btn = bounds(cx, "footer-view-mode");
        assert!(
            left.left() >= row.left() - px(1.) && left.right() <= right.left() + px(1.),
            "width={width} (hidden={hide_sidebar}): filter group {left:?} overlaps trailing controls {right:?} in {row:?}"
        );
        assert!(
            right.right() <= row.right() + px(1.),
            "width={width} (hidden={hide_sidebar}): trailing controls {right:?} overflow row {row:?}"
        );
        assert!(toggle_sub.right() <= right.left() + px(1.));
        assert!(folders.right() <= files.left() + px(1.));
        assert!(view_btn.right() <= row.right() + px(1.));
    }
}

/// In narrow panes (`ultra_compact` and `compact`), focusing the bottom filter bar (via clicking
/// the magnifying glass or `Ctrl+F`) expands the filter box to fill the footer width alongside
/// its filter action buttons, temporarily hiding folders/files/sort/view controls and status
/// summary; leaving focus (Esc, Apply, clicking list) restores the normal footer controls.
#[gpui::test]
fn narrow_footer_filter_expands_while_focused_and_restores_controls_on_blur(
    cx: &mut TestAppContext,
) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.sidebar_width = 0., cx);
        });
    });
    // Ultra-compact pane (< 300px pane width).
    cx.simulate_resize(size(px(280.), px(650.)));
    settle(cx);

    let collapsed_box = bounds(cx, "pane-filter-box");
    assert!(
        collapsed_box.size.width <= crate::theme::s_20() + px(1.),
        "unfocused empty filter collapses to magnifying glass: {collapsed_box:?}"
    );
    assert!(cx.debug_bounds("pane-footer-controls").is_some());
    assert!(cx.debug_bounds("footer-toggle-folders").is_some());
    assert!(cx.debug_bounds("footer-toggle-files").is_some());
    assert!(cx.debug_bounds("footer-folder-order").is_some());
    assert!(cx.debug_bounds("footer-view-mode").is_some());

    // 1. Clicking the magnifying glass expands the filter bar across the footer and hides
    //    right-side controls.
    click_sel(cx, "pane-filter-box");
    let row = bounds(cx, "status-row");
    let expanded_group = bounds(cx, "pane-filter-group");
    let expanded_box = bounds(cx, "pane-filter-box");
    assert!(
        expanded_box.size.width > px(120.),
        "focused narrow filter box expands to fill available width: {expanded_box:?} in {row:?}"
    );
    assert!(
        expanded_group.right() >= row.right() - px(16.),
        "expanded filter group fills footer width: group={expanded_group:?} row={row:?}"
    );
    assert!(cx.debug_bounds("pane-footer-controls").is_none());
    assert!(cx.debug_bounds("footer-toggle-folders").is_none());
    assert!(cx.debug_bounds("footer-toggle-files").is_none());
    assert!(cx.debug_bounds("footer-folder-order").is_none());
    assert!(cx.debug_bounds("footer-view-mode").is_none());
    assert!(cx.debug_bounds("footer-toggle-subfolders").is_some());

    // Typing while expanded shows all filter action buttons cleanly inside the row.
    cx.simulate_input("alpha");
    settle(cx);
    assert!(cx.debug_bounds("footer-filter-pin").is_some());
    assert!(cx.debug_bounds("footer-filter-apply").is_some());
    assert!(cx.debug_bounds("footer-filter-activate").is_some());
    assert!(cx.debug_bounds("pane-filter-clear").is_some());
    let clear_b = bounds(cx, "pane-filter-clear");
    assert!(
        clear_b.right() <= row.right() + px(1.),
        "expanded filter buttons stay within footer row: clear={clear_b:?} row={row:?}"
    );

    // 2. Pressing Escape reverts filter, blurs to list, restores right-side controls, and
    //    collapses back to the magnifying glass.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!view.read_with(cx, |v, _| v.pane_filter_active()));
    assert!(cx.debug_bounds("pane-footer-controls").is_some());
    assert!(cx.debug_bounds("footer-view-mode").is_some());
    let recollapsed = bounds(cx, "pane-filter-box");
    assert!(
        recollapsed.size.width <= crate::theme::s_20() + px(1.),
        "empty unfocused filter re-collapses to magnifying glass: {recollapsed:?}"
    );

    // 3. Ctrl+F also expands the narrow filter bar; applying via Shift+Enter blurs to list,
    //    keeps the filter active, and restores right-side controls.
    cx.simulate_keystrokes("ctrl-f");
    settle(cx);
    assert!(cx.debug_bounds("pane-footer-controls").is_none());
    assert!(bounds(cx, "pane-filter-box").size.width > px(120.));
    cx.simulate_input("beta");
    settle(cx);
    cx.simulate_keystrokes("shift-enter");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.pane_filter_active()));
    assert!(cx.debug_bounds("pane-footer-controls").is_some());
    assert!(cx.debug_bounds("footer-toggle-folders").is_some());

    // Clear filter and verify compact (300..440px pane width) also expands on focus and restores
    // when clicking the file list.
    click_sel(cx, "pane-filter-clear");
    cx.simulate_resize(size(px(400.), px(650.)));
    settle(cx);
    let compact_unfocused = bounds(cx, "pane-filter-box");
    assert!(cx.debug_bounds("pane-footer-controls").is_some());
    click_sel(cx, "pane-filter-box");
    let compact_focused = bounds(cx, "pane-filter-box");
    assert!(
        compact_focused.size.width > compact_unfocused.size.width + px(80.),
        "compact filter box expands when focused: unfocused={compact_unfocused:?} focused={compact_focused:?}"
    );
    assert!(cx.debug_bounds("pane-footer-controls").is_none());
    click_sel(cx, "row-0");
    assert!(cx.debug_bounds("pane-footer-controls").is_some());
}

/// Clicking non-focusable chrome areas (the preview pane or empty title bar) while the narrow
/// bottom filter bar is expanded and focused blurs `footer.filter_input` and restores normal
/// footer controls.
#[gpui::test]
fn narrow_footer_filter_blurs_and_collapses_on_preview_or_title_bar_click(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.sidebar_width = 0.;
                    st.preview_pane = true;
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                    st.tab_strip_place = crate::settings::TabStripPlace::TitleBar;
                },
                cx,
            );
        });
    });
    view.update(cx, |v, cx| {
        v.display.preview_pane = true;
        cx.notify();
    });
    // Wide enough for the preview pane to show while keeping the file-list pane compact (< 440px).
    cx.simulate_resize(size(px(620.), px(650.)));
    settle(cx);

    let filter_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.read(cx)
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    };

    assert!(cx.debug_bounds("preview-pane").is_some());
    assert!(cx.debug_bounds("title-drag").is_some());
    assert!(cx.debug_bounds("pane-footer-controls").is_some());

    // 1. Expand narrow filter bar, then click the preview pane -> blurs and restores controls.
    click_sel(cx, "pane-filter-box");
    assert!(filter_focused(cx));
    assert!(cx.debug_bounds("pane-footer-controls").is_none());

    click_sel(cx, "preview-pane");
    assert!(
        !filter_focused(cx),
        "clicking preview pane must blur footer.filter_input"
    );
    assert!(
        cx.debug_bounds("pane-footer-controls").is_some(),
        "clicking preview pane must restore normal footer controls"
    );

    // 2. Expand narrow filter bar again, then click empty title bar -> blurs and restores controls.
    click_sel(cx, "pane-filter-box");
    assert!(filter_focused(cx));
    assert!(cx.debug_bounds("pane-footer-controls").is_none());

    click_sel(cx, "title-drag");
    assert!(
        !filter_focused(cx),
        "clicking empty title bar must blur footer.filter_input"
    );
    assert!(
        cx.debug_bounds("pane-footer-controls").is_some(),
        "clicking empty title bar must restore normal footer controls"
    );
}

/// Real clicks on filter action buttons while the narrow bottom filter bar is expanded:
/// - `footer-toggle-subfolders` and `footer-filter-pin` keep the filter focused and expanded.
/// - `footer-filter-apply` commits the filter, blurs to the list, and restores footer controls.
/// - `pane-filter-clear` reverts/clears, blurs to the list, and restores footer controls.
#[gpui::test]
fn narrow_footer_filter_action_clicks_preserve_or_exit_expanded_state(cx: &mut TestAppContext) {
    let (_ws, view, _fs, cx) = open_tree(cx, 1200.);
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.sidebar_width = 0., cx);
        });
    });
    cx.simulate_resize(size(px(360.), px(650.)));
    settle(cx);

    let filter_focused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.read(cx)
                .footer
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    };

    // Expand and type a filter query so all action buttons appear.
    click_sel(cx, "pane-filter-box");
    cx.simulate_input("alpha");
    settle(cx);
    assert!(filter_focused(cx));
    assert!(cx.debug_bounds("pane-footer-controls").is_none());

    // 1. Clicking Toggle Subfolders while expanded keeps the filter focused and expanded.
    click_sel(cx, "footer-toggle-subfolders");
    wait_until(cx, &view, "subfolders scan done", |v| {
        v.subfolders_active() && !v.subfolders_scanning()
    });
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.footer.subfolders_on));
    assert!(
        filter_focused(cx),
        "clicking Toggle Subfolders must keep narrow filter focused"
    );
    assert!(
        cx.debug_bounds("pane-footer-controls").is_none(),
        "narrow filter must stay expanded after clicking Toggle Subfolders"
    );

    // 2. Clicking Pin while expanded toggles pin and keeps the filter focused and expanded.
    click_sel(cx, "footer-filter-pin");
    assert!(view.read_with(cx, |v, _| v.footer.keep_filter_on_nav));
    assert!(
        filter_focused(cx),
        "clicking Pin must keep narrow filter focused"
    );
    assert!(
        cx.debug_bounds("pane-footer-controls").is_none(),
        "narrow filter must stay expanded after clicking Pin"
    );

    // 3. Clicking Apply commits the filter, blurs to the list, and restores footer controls.
    click_sel(cx, "footer-filter-apply");
    assert!(!filter_focused(cx));
    assert!(view.read_with(cx, |v, _| v.pane_filter_active()));
    assert!(cx.debug_bounds("pane-footer-controls").is_some());

    // 4. Re-focusing to expand, editing to "alpha.txt", and clicking Clear/Revert (`×`) reverts
    //    back to the applied filter "alpha", blurs, and restores footer controls.
    click_sel(cx, "pane-filter-box");
    assert!(filter_focused(cx));
    assert!(cx.debug_bounds("pane-footer-controls").is_none());
    cx.simulate_keystrokes("end");
    cx.simulate_input(".txt");
    settle(cx);
    assert_eq!(visible_names(cx, &view), ["alpha.txt"]);

    click_sel(cx, "pane-filter-clear");
    assert!(!filter_focused(cx));
    assert_eq!(
        view.read_with(cx, |v, _| v.footer.filter_text.clone()),
        "alpha"
    );
    assert!(cx.debug_bounds("pane-footer-controls").is_some());
}

/// Cycling folder sort order (`footer-folder-order` / `Ctrl+Alt+Shift+I`) is a pane-level setting:
/// it persists across folder navigation on the pane where it was toggled, does not save into
/// per-folder `FolderViewStore`, and stays isolated from other panes in split view.
#[gpui::test]
fn folder_sort_order_cycle_persists_per_pane_across_navigation(cx: &mut TestAppContext) {
    use crate::folder_views::FolderViewStore;
    use crate::settings::FolderOrder;

    let (ws, view, fs, cx) = open_tree(cx, 1200.);
    fs.insert_dir(
        OTHER,
        vec![dir("zeta_sub"), file("a.txt", 1), file("b.txt", 2)],
    );

    // Cycle pane 1 to FilesFirst via the footer button.
    click_sel(cx, "footer-folder-order");
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::FilesFirst
    );
    assert_eq!(
        visible_names(cx, &view),
        ["alpha.txt", "beta.txt", "gamma.rs", "alpha_dir", "log"]
    );

    // Cycling on the pane must NOT pollute FolderViewStore for `DIR`.
    let remembered = cx.update(|_, cx| {
        FolderViewStore::global(cx)
            .read(cx)
            .peek(Path::new(DIR))
    });
    assert_eq!(
        remembered.and_then(|v| v.picked.folders),
        None,
        "pane-level folder sort order toggle must not save per-folder"
    );

    // Navigating to a child folder and to an unrelated folder must KEEP FilesFirst on this pane.
    let child_path = Path::new(DIR).join("alpha_dir");
    let child_str = child_path.to_string_lossy().into_owned();
    view.update(cx, |v, cx| {
        v.navigate(child_path.clone(), NavKind::New, cx);
    });
    wait_until(cx, &view, "nav to child", loaded(&child_str));
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::FilesFirst,
        "child folder must keep pane's FilesFirst setting"
    );

    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &view, "nav to other", loaded(OTHER));
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::FilesFirst,
        "unrelated folder must keep pane's FilesFirst setting"
    );
    assert_eq!(
        visible_names(cx, &view),
        ["a.txt", "b.txt", "only_file.txt", "only_dir", "zeta_sub"],
        "files must still sort before folders after navigating"
    );

    // Cycle again to Mixed, then navigate back to `DIR` — pane keeps Mixed.
    click_sel(cx, "footer-folder-order");
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::Mixed
    );
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(DIR), NavKind::New, cx);
    });
    wait_until(cx, &view, "nav back to root", loaded(DIR));
    assert_eq!(
        view.read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::Mixed,
        "navigating back must keep pane's Mixed setting"
    );
    assert_eq!(
        visible_names(cx, &view),
        ["alpha.txt", "alpha_dir", "beta.txt", "gamma.rs", "log"]
    );

    // Split into a second pane: pane 2 starts with default FoldersFirst while pane 1 keeps Mixed.
    view.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    settle(cx);
    let panes = ws.update(cx, |ws, _| ws.pane_views());
    assert_eq!(panes.len(), 2);
    assert_eq!(
        panes[0].read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::Mixed,
        "pane 1 keeps Mixed after splitting"
    );
    assert_ne!(
        panes[1].read_with(cx, |v, _| FolderOrder::of(&v.sort)),
        FolderOrder::Mixed,
        "pane 2 starts independent of pane 1's folder order toggle"
    );
}

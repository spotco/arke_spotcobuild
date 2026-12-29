// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The title row and the pane rows: the search box sits centered in the window's title row and
//! searches the active pane (each pane keeps its own query); every pane's first row holds Up, its
//! path bar, the folder's or the selection's buttons, and the view buttons; what a pane is
//! filtered by is the search box's (its tokens and scope). The item count and the selection's
//! summary are in the status chip (`tests/status_chip.rs`).

use std::sync::Arc;

use gpui::{Bounds, Focusable as _, Modifiers, MouseButton, Pixels, Point, point, px, size};

use super::*;
use crate::theme;

const DEEP: &str = r"C:\top1\projects\clients\acme\reports";
const OTHER: &str = r"C:\other";

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

/// Arke shows Windows' shield only while running as administrator on its own (#955): in the
/// sidebar top row in compact chrome, and in the conventional title row when `compact_chrome = false`.
#[gpui::test]
fn the_title_row_marks_an_administrators_arke(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let (_ws, cx) = setup_workspace(cx, fs, r"C:\o");
    settle(cx);
    assert!(cx.debug_bounds("admin-mark").is_none());
    cx.update(|_, cx| cx.set_global(crate::explorer::AdminAlone));
    settle(cx);
    let mark = cx
        .debug_bounds("admin-mark")
        .expect("the shield in compact chrome");
    let sidebar = cx.debug_bounds("sidebar-column").expect("the sidebar");
    assert!(mark.left() >= sidebar.left() && mark.right() <= sidebar.right());

    // Conventional chrome fallback: the shield sits on the right side of the standalone title row.
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.compact_chrome = false, cx));
    });
    settle(cx);
    let mark = cx
        .debug_bounds("admin-mark")
        .expect("the shield in conventional chrome");
    let row = cx.debug_bounds("title-row").expect("the title row");
    assert!(mark.left() > row.center().x && mark.right() <= row.right());
}

/// Whether a screen reader reads the pane row's button `id` as focused: the one the keyboard is
/// on. The two "⋯" buttons have one name, so the element tells them apart.
fn keyboard_on(cx: &mut VisualTestContext, id: &str) -> bool {
    screen::connect(cx);
    let element = format!("\"{id}\"");
    screen::Screen::read(cx).focused().is_some_and(|n| {
        n.json()["element_id"]
            .as_str()
            .is_some_and(|e| e.contains(&element))
    })
}

/// Presses "⋯" in the pane row where it is drawn, and lets the menu it opens settle.
fn press_row_more(cx: &mut VisualTestContext) {
    settle(cx);
    let more = cx.debug_bounds("row-more").expect("⋯ is drawn");
    cx.simulate_click(more.center(), Modifiers::none());
    settle(cx);
}

fn open_deep(
    cx: &mut TestAppContext,
    width: f32,
) -> (Entity<Workspace>, Entity<Explorer>, &mut VisualTestContext) {
    let fs = FakeFs::new();
    fs.insert_many(DEEP, 3);
    fs.insert_many(OTHER, 2);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), DEEP);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DEEP));
    cx.simulate_resize(size(px(width), px(650.)));
    settle(cx);
    (ws, view, cx)
}

/// The folder of #528's report (`D:\Transfer\Programs\Word\Macros`), five levels deep.
const ISSUE: &str = r"C:\Transfer\Programs\Word\Macros";
/// A shallow folder holding the same files as [`ISSUE`], so the pane row has the same to show.
const SHALLOW: &str = r"C:\shallow";

/// Like [`open_deep`], on [`ISSUE`], with [`SHALLOW`] and [`OTHER`] beside it.
fn open_pair(
    cx: &mut TestAppContext,
    width: f32,
) -> (Entity<Workspace>, Entity<Explorer>, &mut VisualTestContext) {
    let fs = FakeFs::new();
    fs.insert_many(ISSUE, 3);
    fs.insert_many(SHALLOW, 3);
    fs.insert_many(OTHER, 2);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), ISSUE);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(ISSUE));
    cx.simulate_resize(size(px(width), px(650.)));
    settle(cx);
    (ws, view, cx)
}

/// Shows `path` in `view`, loaded and drawn.
fn go(cx: &mut VisualTestContext, view: &Entity<Explorer>, path: &str) {
    view.update(cx, |e, cx| {
        e.navigate(PathBuf::from(path), NavKind::New, cx);
    });
    wait_until(cx, view, path, loaded(path));
    settle(cx);
}

/// What the pane row draws besides the path, by debug selector, and the path bar's width: at a
/// given width the same in every folder (#528).
fn row_drawn(cx: &mut VisualTestContext) -> (Vec<&'static str>, Pixels) {
    const PIECES: [&str; 10] = [
        "sel-open",
        "sel-rename",
        "sel-cut",
        "sel-copy",
        "sel-delete",
        "sel-more",
        "sort-options",
        "view-switcher",
        "view-options",
        "row-more",
    ];
    let drawn = PIECES
        .into_iter()
        .filter(|id| cx.debug_bounds(id).is_some())
        .collect();
    (drawn, bounds(cx, "path-bar").size.width)
}

/// Splits the tab; the right pane shows [`OTHER`].
fn split(
    ws: &Entity<Workspace>,
    left: &Entity<Explorer>,
    cx: &mut VisualTestContext,
) -> Entity<Explorer> {
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    cx.run_until_parked();
    let right = ws.update(cx, |ws, _| ws.pane_views()[1].clone());
    right.update(cx, |e, cx| {
        e.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &right, "right pane", loaded(OTHER));
    settle(cx);
    right
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} drawn"))
}

fn near(a: Pixels, b: Pixels, within: f32) -> bool {
    (a - b).abs() <= px(within)
}

/// Whether `view`'s search box has keyboard focus.
fn searching(cx: &mut VisualTestContext, view: &Entity<Explorer>) -> bool {
    cx.update(|window, cx| {
        view.read(cx)
            .filter_input_for_test()
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    })
}

fn press(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx);
}

const LONG_QUERY: &str = "quarterly budget review summary for the acme corporation account \
     with every attachment, draft and note from this year, and then some more words";

#[gpui::test]
fn the_title_row_has_no_search_bar_and_popup_opens_on_alt_shift_f(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Vertical,
                cx,
            );
        });
    });
    settle(cx);
    assert!(
        cx.debug_bounds("title-row").is_none(),
        "default compact chrome omits standalone title row"
    );
    assert!(
        cx.debug_bounds("filter-box").is_none(),
        "top bar search input is removed"
    );
    assert!(cx.debug_bounds("search-panel").is_none());
    // The pane's own row sits right at the top: Up, the path bar, then the trailing menu.
    let row = bounds(cx, "pane-row");
    let path = bounds(cx, "path-bar");
    assert!(row.top() < theme::h_bar());
    assert!(path.top() >= row.top() && path.bottom() <= row.bottom());
    assert!(
        path.size.width > px(600.),
        "the path bar fills the pane row"
    );
    // Alt+Shift+F opens the floating search popup with the search input focused and centered.
    cx.simulate_keystrokes("alt-shift-f");
    settle(cx);
    assert!(searching(cx, &view));
    let panel = bounds(cx, "search-panel");
    let search = bounds(cx, "filter-box");
    assert!(
        panel.contains(&search.center()),
        "{search:?} inside {panel:?}"
    );
    assert!(
        near(panel.center().x, px(800.), 2.),
        "{panel:?} centered in window"
    );
}

#[gpui::test]
fn long_text_in_popup_search_stays_inside_window(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1000.);
    cx.simulate_keystrokes("alt-shift-f");
    cx.simulate_input(&LONG_QUERY.repeat(2));
    settle(cx);
    assert!(view.update(cx, |v, _| v.query.len()) > 200);
    let panel = bounds(cx, "search-panel");
    let search = bounds(cx, "filter-box");
    assert!(panel.contains(&search.center()));
    assert!(panel.left() >= px(0.) && panel.right() <= px(1000.));
    // Closing the popup dismisses the overlay while keeping the query.
    view.update_in(cx, Explorer::cancel_path_edit);
    settle(cx);
    assert!(cx.debug_bounds("search-panel").is_none());
    assert!(cx.debug_bounds("filter-box").is_none());
}

#[gpui::test]
fn splitting_the_tab_does_not_move_the_title_row(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1600.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.compact_chrome = false, cx));
    });
    settle(cx);
    let title = bounds(cx, "title-row");
    split(&ws, &left, cx);
    assert_eq!(bounds(cx, "title-row"), title);
}

/// Each pane keeps its own query; the search box shows the active pane's. A filtered pane beside
/// the active one says its query after its path (#216), which brings it back to the search box;
/// the pane row has no chip of its own.
#[gpui::test]
fn each_pane_keeps_its_own_filter(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1600.);
    let right = split(&ws, &left, cx);
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::Activated));
    settle(cx);
    cx.dispatch_action(FocusFilter);
    cx.simulate_input("qu");
    settle(cx);
    assert!(searching(cx, &left));

    // The right pane becomes active: the search box is its own, empty one.
    right.update(cx, |_, cx| cx.emit(ExplorerEvent::Activated));
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.active_pane()), 1);
    assert_eq!(left.update(cx, |v, _| v.query.clone()), "qu");
    assert!(right.update(cx, |v, _| v.query.is_empty()));
    cx.dispatch_action(FocusFilter);
    settle(cx);
    assert!(searching(cx, &right), "Ctrl+F searches the active pane");
    cx.simulate_input("x");
    settle(cx);
    assert_eq!(right.update(cx, |v, _| v.query.clone()), "x");
    assert_eq!(left.update(cx, |v, _| v.query.clone()), "qu");

    // Escape clears only the right pane's filter.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(right.update(cx, |v, _| v.query.is_empty()));
    assert_eq!(left.update(cx, |v, _| v.query.clone()), "qu");

    // The left pane's tag: activates it and reopens the popup search with its query.
    assert!(
        cx.debug_bounds("filter-chip").is_none(),
        "no chip in the pane row"
    );
    let tag = bounds(cx, "path-filter-tag").center();
    press(cx, tag);
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.active_pane()), 0);
    assert!(searching(cx, &left));

    // × on the tag (after closing the popup and switching panes) clears that pane's filter.
    left.update_in(cx, Explorer::cancel_path_edit);
    right.update(cx, |_, cx| cx.emit(ExplorerEvent::Activated));
    settle(cx);
    let clear = bounds(cx, "path-filter-tag-clear").center();
    press(cx, clear);
    assert!(left.update(cx, |v, _| v.query.is_empty()));
    assert!(cx.debug_bounds("path-filter-tag").is_none());
}

#[gpui::test]
fn the_searched_pane_is_outlined_while_typing(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    assert!(cx.debug_bounds("search-target").is_none());
    cx.dispatch_action(FocusFilter);
    settle(cx);
    let outline = bounds(cx, "search-target");
    assert!(outline.top() >= px(0.));
    view.update_in(cx, Explorer::cancel_path_edit);
    settle(cx);
    assert!(cx.debug_bounds("search-target").is_none());
}

/// A click in the preview pane leaves the search box, as one in the list does.
#[gpui::test]
fn a_click_in_the_preview_pane_leaves_the_search_box(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    view.update(cx, |v, cx| {
        v.display.preview_pane = true;
        cx.notify();
    });
    settle(cx);
    cx.dispatch_action(FocusFilter);
    settle(cx);
    assert!(searching(cx, &view));
    let preview = bounds(cx, "preview-pane").center();
    press(cx, preview);
    assert!(!searching(cx, &view));
}

/// A press anywhere outside the path input ends editing, also on parts that don't take focus:
/// the column headers and the title row (in conventional chrome).
#[gpui::test]
fn a_press_outside_the_path_input_ends_editing(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 1000.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.compact_chrome = false, cx));
    });
    settle(cx);
    let editing = super::path_bar::editing_path;
    for target in ["headers", "title"] {
        cx.dispatch_action(FocusPathBar);
        settle(cx);
        assert!(editing(cx), "editing before pressing the {target}");
        let path = bounds(cx, "path-bar");
        let at = match target {
            "headers" => point(path.left() + px(40.), path.bottom() + px(25.)),
            _ => bounds(cx, "title-row").origin + point(px(4.), px(24.)),
        };
        press(cx, at);
        assert!(!editing(cx), "a press on the {target} ends editing");
    }
    // A press inside the input keeps editing.
    cx.dispatch_action(FocusPathBar);
    settle(cx);
    let input = bounds(cx, "path-bar").center();
    press(cx, input);
    assert!(editing(cx));
}

/// The pane row carries no separate filter chip; an active popup query shows only its compact
/// clickable tag inside the path bar so the path bar keeps its room.
#[gpui::test]
fn the_pane_row_has_no_query_description(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1000.);
    let before = bounds(cx, "path-bar").size.width;
    cx.dispatch_action(FocusFilter);
    cx.simulate_input("file");
    settle(cx);
    let parts = view.update(cx, |v, cx| v.info_parts(cx));
    assert!(
        parts.iter().all(|p| !p.contains("file")),
        "no description of the query: {parts:?}"
    );
    view.update_in(cx, Explorer::cancel_path_edit);
    settle(cx);
    assert!(cx.debug_bounds("filter-chip").is_none());
    assert!(
        cx.debug_bounds("path-filter-tag").is_some(),
        "active popup query is reachable via path-bar tag"
    );
    let after = bounds(cx, "path-bar").size.width;
    assert!(
        near(after, before, 1.),
        "the path bar keeps its room: {before:?} -> {after:?}"
    );
}

/// The filters set from the panel are tokens in the search box, before the text typed: a term
/// typed by hand becomes one when a space ends it, Backspace at the start of the text removes the
/// last one, × removes one, Esc clears the box. The query stays one text.
#[gpui::test]
fn conditions_are_tokens_in_the_search_box(cx: &mut TestAppContext) {
    use arke_core::index_query::Facet;
    let (_ws, view, cx) = open_deep(cx, 1600.);
    let query = |cx: &mut VisualTestContext| view.update(cx, |v, _| v.query.clone());
    // The tokens as a screen reader finds them: each named on its × button.
    let terms = super::search::search_tokens;
    let input = view.update(cx, |v, _| v.filter_input_for_test());
    let typed = |cx: &mut VisualTestContext| input.update(cx, |i, _| i.text().to_owned());
    cx.dispatch_action(FocusFilter);
    settle(cx);

    view.update_in(cx, |v, window, cx| {
        v.set_facet(Facet::Type, Some("type:image"), window, cx);
    });
    settle(cx);
    assert_eq!(query(cx), "type:image");
    assert_eq!(terms(cx), [t!("filter.type_image").into_owned()]);
    assert_eq!(typed(cx), "", "the term is a token, not text");
    assert!(cx.debug_bounds("filter-token-0").is_some());
    assert!(
        cx.debug_bounds("filter-chip").is_none(),
        "nothing in the pane row"
    );

    cx.simulate_input("qu");
    assert_eq!(query(cx), "type:image qu");
    cx.simulate_keystrokes("backspace backspace");
    assert_eq!(query(cx), "type:image", "Backspace edits the text first");
    cx.simulate_keystrokes("backspace");
    assert!(terms(cx).is_empty(), "then takes the last token");
    assert_eq!(query(cx), "");

    // Typed by hand: a token once a space ends it; the text goes on after it.
    cx.simulate_input("ext:txt ");
    assert_eq!(terms(cx), ["ext:txt"]);
    assert_eq!(typed(cx), "");
    cx.simulate_input("me");
    assert_eq!(query(cx), "ext:txt me");
    settle(cx);
    let remove = bounds(cx, "filter-token-remove-0").center();
    press(cx, remove);
    assert!(terms(cx).is_empty());
    assert_eq!(query(cx), "me");

    // Esc clears the text and the tokens.
    view.update_in(cx, |v, window, cx| {
        v.set_facet(Facet::Size, Some("size:>1mb"), window, cx);
    });
    assert_eq!(query(cx), "size:>1mb me");
    cx.simulate_keystrokes("escape");
    assert_eq!(query(cx), "");
    assert!(terms(cx).is_empty());
}

/// A box too narrow for every token shows one counting them, and its × removes them all; a wide
/// one shows each.
#[gpui::test]
fn conditions_collapse_to_a_count_in_a_narrow_box(cx: &mut TestAppContext) {
    use arke_core::index_query::Facet;
    for (width, counted) in [(1600., false), (300., true)] {
        let (_ws, view, cx) = open_deep(cx, width);
        cx.dispatch_action(FocusFilter);
        view.update_in(cx, |v, window, cx| {
            v.set_facet(Facet::Type, Some("type:image"), window, cx);
            v.set_facet(Facet::Size, Some("size:>1mb"), window, cx);
            v.set_facet(Facet::Date, Some("dm:thisweek"), window, cx);
        });
        settle(cx);
        assert_eq!(
            cx.debug_bounds("filter-token-count").is_some(),
            counted,
            "{width}: counted"
        );
        assert_eq!(
            cx.debug_bounds("filter-token-2").is_some(),
            !counted,
            "{width}: each token"
        );
        let search = bounds(cx, "filter-box");
        assert!(
            search.right() <= px(width),
            "{width}: the box stays inside the window"
        );
        if counted {
            let remove = bounds(cx, "filter-token-count-remove").center();
            press(cx, remove);
            assert!(view.update(cx, |v, _| v.query.is_empty()));
        }
    }
}

/// Split view: no orange outline or wash on the active pane; instead the unfocused pane is dimmed
/// by `Settings::unfocused_pane_opacity` (default 35%), while single-pane windows stay at `1.0`.
/// Clicking the unfocused pane immediately activates it and swaps dimming cleanly.
#[gpui::test]
fn unfocused_pane_dims_without_orange_highlight_and_clicks_activate(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1600.);
    assert!(cx.debug_bounds("active-pane-outline").is_none(), "unsplit");
    assert!(cx.debug_bounds("active-pane-tint").is_none(), "unsplit");
    assert!(cx.debug_bounds("unfocused-pane").is_none(), "unsplit");
    assert_eq!(left.read_with(cx, Explorer::pane_opacity), 1.0);

    let right = split(&ws, &left, cx);
    assert!(
        cx.debug_bounds("active-pane-outline").is_none(),
        "no orange outline on active pane"
    );
    assert!(
        cx.debug_bounds("active-pane-tint").is_none(),
        "no orange wash on active pane"
    );
    assert!(
        cx.debug_bounds("unfocused-pane").is_some(),
        "unfocused pane is marked and dimmed"
    );
    assert_eq!(right.read_with(cx, Explorer::pane_opacity), 1.0);
    assert!((left.read_with(cx, Explorer::pane_opacity) - 0.35).abs() < 1e-5);

    // Custom JSON setting value (e.g. 60 -> 0.60) updates unfocused dimming immediately.
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(|st| st.unfocused_pane_opacity = 60, cx);
        });
    });
    settle(cx);
    assert_eq!(right.read_with(cx, Explorer::pane_opacity), 1.0);
    assert!((left.read_with(cx, Explorer::pane_opacity) - 0.60).abs() < 1e-5);

    // Clicking anywhere in the unfocused dimmed pane immediately activates it, restoring 1.0
    // opacity and dimming the previously active pane.
    let dim_bounds = bounds(cx, "unfocused-pane");
    press(cx, dim_bounds.center());
    assert_eq!(left.read_with(cx, Explorer::pane_opacity), 1.0);
    assert!((right.read_with(cx, Explorer::pane_opacity) - 0.60).abs() < 1e-5);

    // Unsplit again: single pane stays at full 1.0 opacity with no unfocused-pane dimming.
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    cx.run_until_parked();
    settle(cx);
    assert!(cx.debug_bounds("active-pane-outline").is_none());
    assert!(cx.debug_bounds("active-pane-tint").is_none());
    assert!(cx.debug_bounds("unfocused-pane").is_none());
    assert_eq!(left.read_with(cx, Explorer::pane_opacity), 1.0);
}

/// #646: the path bar is a field at rest in each pane of a split tab, with the search box's
/// resting fill and no line. Editing it gives the search box's focused fill and line at the same
/// place and height, and leaves the other pane's at rest.
#[gpui::test]
fn the_path_bar_is_a_field_in_each_pane(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1600.);
    let right = split(&ws, &left, cx);
    let resting = crate::components::search_field(false, false);
    assert!(resting.0.a > 0., "the resting field has a fill");
    let field = |cx: &mut VisualTestContext, view: &Entity<Explorer>| {
        view.update(cx, |v, _| {
            (v.path_bar_bounds_for_test(), v.path_field_for_test())
        })
    };
    let (left_bar, left_field) = field(cx, &left);
    let (right_bar, right_field) = field(cx, &right);
    assert!(
        left_bar.size.width > px(0.) && right_bar.size.width > px(0.),
        "each pane draws its bar: {left_bar:?}, {right_bar:?}"
    );
    assert!(
        left_bar.right() <= right_bar.left(),
        "two bars, side by side: {left_bar:?}, {right_bar:?}"
    );
    assert_eq!(left_field, resting, "left pane at rest");
    assert_eq!(right_field, resting, "right pane at rest");

    right.update_in(cx, |v, window, cx| {
        v.focus_path_bar(&crate::explorer::FocusPathBar, window, cx);
    });
    settle(cx);
    // A bar is edited; the right pane's, as its field drawn below says.
    assert!(super::path_bar::editing_path(cx));
    let (editing_bar, editing_field) = field(cx, &right);
    assert_eq!(
        editing_field,
        crate::components::search_field(true, false),
        "editing: the search box's focused look"
    );
    assert_ne!(editing_field, resting, "editing reads apart from rest");
    assert_eq!(
        (editing_bar.origin, editing_bar.size.height),
        (right_bar.origin, right_bar.size.height),
        "the bar doesn't move or change height while edited"
    );
    assert_eq!(field(cx, &left).1, resting, "the other pane stays at rest");
}

/// A search box too narrow for "Search <folder> (Ctrl+F)" shows the short placeholder.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn a_narrow_search_box_shows_the_short_placeholder(cx: &mut TestAppContext) {
    // A screen reader names the popup search box by the placeholder it shows.
    let placeholder = super::search::search_box_name;
    let (_ws, _view, cx) = open_deep(cx, 1600.);
    cx.simulate_keystrokes("alt-shift-f");
    settle(cx);
    let wide = placeholder(cx);
    assert!(wide.contains("reports"), "{wide}");
    cx.simulate_resize(size(px(300.), px(650.)));
    settle(cx);
    let narrow = placeholder(cx);
    assert_eq!(
        narrow,
        format!("{} (Alt+Shift+F)", t!("filter.placeholder"))
    );
    assert!(!narrow.contains("reports"));
    cx.simulate_resize(size(px(1600.), px(650.)));
    settle(cx);
    assert_eq!(placeholder(cx), wide);
}

/// A click in the split tab's shared preview leaves the search box too.
#[gpui::test]
fn a_click_in_the_shared_preview_leaves_the_search_box(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1700.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    let right = split(&ws, &left, cx);
    settle(cx);
    assert!(
        ws.update(cx, |ws, _| ws.shared_preview_for_test())
            .is_some()
    );
    cx.dispatch_action(FocusFilter);
    settle(cx);
    let active = ws.update(cx, |ws, _| ws.active_view().clone());
    assert_eq!(active, right);
    assert!(searching(cx, &active));
    let preview = bounds(cx, "shared-preview").center();
    press(cx, preview);
    assert!(!searching(cx, &active));
}

#[gpui::test]
fn a_narrow_window_keeps_everything_in_reach(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 800.);
    assert!(bounds(cx, "arke-menu-button").right() <= px(800.));
    assert!(bounds(cx, "path-bar").size.width >= px(150.));
    cx.simulate_keystrokes("alt-shift-f");
    settle(cx);
    let search = bounds(cx, "filter-box");
    assert!(search.size.width >= px(200.), "{search:?}");
    assert!(search.left() >= px(0.) && search.right() <= px(800.));
}

/// Enables every inline pane-bar action and view tool for tests exercising classic bar folding.
fn show_full_bar(cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(crate::layout::show_all_pane_bar, cx);
        });
    });
    settle(cx);
}

/// With items selected the pane row shows their actions; the path bar keeps its room. The item
/// count isn't in the row but in the status row under the list (#528).
#[gpui::test]
fn the_selection_actions_share_the_pane_row(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    show_full_bar(cx);
    let status = bounds(cx, "status-row");
    assert!(
        status.top() >= bounds(cx, "pane-row").bottom(),
        "the item count is under the list, not in the row: {status:?}"
    );
    // Narrow enough for the selection to give way.
    cx.simulate_resize(size(px(1000.), px(650.)));
    settle(cx);
    cx.simulate_keystrokes("ctrl-a");
    settle(cx);
    assert_eq!(view.update(cx, |v, _| v.selection.len()), 3);
    let row = bounds(cx, "pane-row");
    let actions = bounds(cx, "selection-actions");
    assert!(actions.top() >= row.top() && actions.bottom() <= row.bottom());
    // At this width the buttons used to squeeze the path bar down to its 160 px minimum (#388).
    assert!(bounds(cx, "path-bar").size.width >= path_keep() - px(0.5));
    assert!(bounds(cx, "path-bar").right() <= actions.left());
}

/// Narrowest the selection's buttons let the path bar get before they fold into "⋯": the width
/// below which it keeps only the current folder (`explorer/top_bar.rs` `path_compact_below`).
fn path_keep() -> Pixels {
    theme::scaled_px(200.)
}

/// #388: the selection's buttons fold into "⋯" before they squeeze the path bar, at whatever
/// width: with any of them in the row the path bar keeps [`path_keep`] and the current folder,
/// and the full fold leaves the path bar as wide as with nothing selected, give or take the "⋯".
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn the_selection_never_squeezes_the_path_bar(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1600.);
    show_full_bar(cx);
    // `crumb`: the current folder's breadcrumb.
    let check =
        |cx: &mut VisualTestContext, view: &Entity<Explorer>, crumb: &'static str, at: String| {
            select(cx, view, false);
            let before = bounds(cx, "path-bar").size.width;
            select(cx, view, true);
            let path = bounds(cx, "path-bar");
            let actions = bounds(cx, "selection-actions");
            let folded = folded(cx);
            let at = format!("{at}, folded {folded}: {path:?} {actions:?}");
            assert!(path.right() <= actions.left() + px(0.5), "{at}");
            if folded {
                assert!(
                    path.size.width + actions.size.width + theme::s_4() >= before - px(0.5),
                    "the fold takes only its own room: {at}, before {before:?}"
                );
            } else {
                assert!(path.size.width >= path_keep() - px(0.5), "{at}");
            }
            let current = bounds(cx, crumb);
            assert!(
                current.size.width > px(0.) && current.right() <= path.right() + px(0.5),
                "the current folder is drawn: {at}"
            );
        };
    for width in [1600., 1300., 1150., 1000., 900.] {
        cx.simulate_resize(size(px(width), px(650.)));
        settle(cx);
        // C: › top1 › projects › clients › acme › reports
        check(cx, &left, "crumb-5", format!("{width} px"));
    }
    // Split view: the right pane (on OTHER, drawn last) gets Copy to/Move to the other side.
    cx.simulate_resize(size(px(1600.), px(650.)));
    settle(cx);
    // Only the right pane holds a selection, so the buttons found are its own.
    select(cx, &left, false);
    let right = split(&ws, &left, cx);
    for width in [2400., 2000., 1800., 1600., 1400.] {
        cx.simulate_resize(size(px(width), px(650.)));
        settle(cx);
        assert!(
            bounds(cx, "path-bar").left() > px(width / 2.),
            "the right pane's path bar is the one measured"
        );
        // C: › other
        check(cx, &right, "crumb-1", format!("{width} px, split"));
    }
}

/// Selects all of `view`'s items, or none.
fn select(cx: &mut VisualTestContext, view: &Entity<Explorer>, all: bool) {
    view.update(cx, |v, cx| {
        v.selection.clear();
        if all && let Some(entries) = v.view() {
            v.selection.select_all(&entries);
        }
        cx.notify();
    });
    settle(cx);
}

/// Every button in "⋯": only "⋯" is drawn (Delete is the last to go).
fn folded(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("sel-more").is_some() && cx.debug_bounds("sel-delete").is_none()
}

/// Selects `view`'s first item alone.
fn select_one(cx: &mut VisualTestContext, view: &Entity<Explorer>) {
    view.update(cx, |v, cx| {
        v.selection.clear();
        if let Some(entry) = v.view().and_then(|entries| entries.first().cloned()) {
            v.selection.select_name(entry.name);
        }
        cx.notify();
    });
    settle(cx);
    assert_eq!(view.update(cx, |v, _| v.selection.len()), 1);
}

/// One item's buttons, in the order they move into "⋯".
const ONE_ITEM_BUTTONS: [&str; 5] = [
    "sel-open",
    "sel-rename",
    "sel-cut",
    "sel-copy",
    "sel-delete",
];

/// #388, #474, #528: with one item selected (one more button, Rename) and the preview pane open,
/// the row gives way in steps as the window narrows: the view switcher, then Sort into "⋯", then
/// the buttons move into "⋯" one at a time (the least used first, Delete last). The width
/// decides, not the folder: a five-level folder and a shallow one with the same files draw the
/// same row at every width, the path bar keeping its share while any button is drawn and the deep
/// path collapsing levels inside it.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn the_buttons_fold_by_the_width_alone(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_pair(cx, 2200.);
    show_full_bar(cx);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    let levels = arke_core::path::breadcrumbs(std::path::Path::new(ISSUE)).len();
    // Everything drawn; some buttons in "⋯"; only "⋯".
    let mut seen = [false; 3];
    let mut collapsed = false;
    // Steps smaller than the room any stage spans.
    for width in (500..=2200_u16).rev().step_by(20) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        go(cx, &view, SHALLOW);
        select_one(cx, &view);
        let shallow = row_drawn(cx);
        go(cx, &view, ISSUE);
        select_one(cx, &view);
        let deep = row_drawn(cx);
        let drawn = ONE_ITEM_BUTTONS.map(|id| cx.debug_bounds(id).is_some());
        let more = cx.debug_bounds("sel-more").is_some();
        let sort = cx.debug_bounds("sort-options").is_some();
        let switcher = cx.debug_bounds("view-switcher").is_some();
        let shown = super::path_bar::crumbs(cx).len();
        let share = view.update(cx, |v, _| v.path_bar_share_for_test());
        let row = view.update(cx, |v, _| v.row_debug_for_test());
        let at = format!(
            "{width} px: {drawn:?}, ⋯ {more}, sort {sort}, switcher {switcher}, \
             {shown} of {levels}, share {share:?}; {row}"
        );
        assert_eq!(deep.0, shallow.0, "the same row in either folder: {at}");
        assert!(
            near(deep.1, shallow.1, 0.5),
            "the same path bar in either folder, {:?} and {:?}: {at}",
            deep.1,
            shallow.1
        );
        // The least used go first: a button in "⋯" never has a less used one still drawn.
        assert!(drawn.windows(2).all(|w| !w[0] || w[1]), "{at}");
        assert!(
            !switcher || sort,
            "the view switcher goes before Sort: {at}"
        );
        assert_eq!(
            more,
            drawn.contains(&false) || !sort,
            "⋯ holds what isn't drawn: {at}"
        );
        assert!(
            !drawn.contains(&false) || !sort,
            "the view tools go before any button: {at}"
        );
        if drawn.contains(&true) {
            assert!(
                deep.1 >= share - px(0.5),
                "the path bar keeps its share beside the buttons: {at}"
            );
        }
        collapsed |= shown < levels;
        if !more {
            seen[0] = true;
        } else if drawn.contains(&false) && drawn[4] {
            seen[1] = true;
        } else if !drawn[4] {
            seen[2] = true;
        }
    }
    assert_eq!(seen, [true; 3], "every stage at some width");
    assert!(
        collapsed,
        "the deep path collapsed levels in its box on the way"
    );
}

/// #528, as reported: in a window about 960 px wide, one file selected in a five-level folder
/// (`D:\Transfer\Programs\Word\Macros`) left only "● 1 ⋯" beside the whole path, every button in
/// "⋯", and with nothing selected the path collapsed anyway. Now the path bar keeps its share of
/// the pane and the buttons there is room for beside it show, as in a shallow folder.
#[gpui::test]
fn a_960_px_window_keeps_the_buttons_in_a_deep_folder(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_pair(cx, 960.);
    show_full_bar(cx);
    select_one(cx, &view);
    let deep = row_drawn(cx);
    assert!(
        !folded(cx) && cx.debug_bounds("sel-delete").is_some(),
        "buttons beside the path: {deep:?}"
    );
    let path = bounds(cx, "path-bar");
    let actions = bounds(cx, "selection-actions");
    assert!(
        path.right() <= actions.left() + px(0.5),
        "{path:?} {actions:?}"
    );
    let share = view.update(cx, |v, _| v.path_bar_share_for_test());
    assert!(
        path.size.width >= share - px(0.5),
        "{path:?}, share {share:?}"
    );
    // Drawn whole, not cut off by the row.
    let delete = bounds(cx, "sel-delete");
    assert!(
        delete.right() <= actions.right() + px(0.5),
        "{delete:?} {actions:?}"
    );
    go(cx, &view, SHALLOW);
    select_one(cx, &view);
    assert_eq!(row_drawn(cx).0, deep.0, "the same row in a shallow folder");
}

/// #474: with nothing selected, the view tools give way as the window narrows, the view switcher
/// first (to the view options button alone), then Sort into a "⋯" of its own.
#[gpui::test]
fn the_view_tools_fold_in_order(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 2000.);
    show_full_bar(cx);
    // The switcher and Sort; the view button and Sort; the view button and "⋯".
    let mut seen = [false; 3];
    let mut before: Option<(u16, (bool, bool))> = None;
    for width in (400..=2000_u16).rev().step_by(20) {
        let stage = view_tools_at(cx, &view, width, &mut seen);
        // "⋯" for Sort saves only 16 px: walk back over a step that changed 2 px at a time, so
        // a stage narrower than a step is seen too.
        if let Some((wider, was)) = before
            && was != stage
        {
            for between in (width + 2..wider).rev().step_by(2) {
                view_tools_at(cx, &view, between, &mut seen);
            }
        }
        before = Some((width, stage));
    }
    assert_eq!(seen, [true; 3], "every stage at some width");
}

/// The window `width` wide with nothing selected: checks the pane row's view tools, notes in
/// `seen` which stage they are at, and returns the switcher's and Sort's.
fn view_tools_at(
    cx: &mut VisualTestContext,
    view: &Entity<Explorer>,
    width: u16,
    seen: &mut [bool; 3],
) -> (bool, bool) {
    cx.simulate_resize(size(px(f32::from(width)), px(650.)));
    settle(cx);
    let switcher = cx.debug_bounds("view-switcher").is_some();
    let sort = cx.debug_bounds("sort-options").is_some();
    let options = cx.debug_bounds("view-options").is_some();
    let more = cx.debug_bounds("row-more").is_some();
    let row = view.update(cx, |v, _| v.row_debug_for_test());
    let at = format!("{width} px: switcher {switcher}, sort {sort}, more {more}; {row}");
    assert!(options, "the view options button never folds: {at}");
    assert!(!switcher || sort, "the switcher goes before Sort: {at}");
    assert_eq!(more, !sort, "⋯ holds Sort: {at}");
    seen[0] |= switcher && sort;
    seen[1] |= !switcher && sort;
    seen[2] |= more;
    (switcher, sort)
}

/// #474: Sort folded into "⋯" is in its menu, with the current column and direction checked,
/// and in reach from the keyboard: F6 to the pane row, the arrows to "⋯", Enter.
#[gpui::test]
fn the_folded_sort_is_in_the_menu(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 2000.);
    show_full_bar(cx);
    let mut found = None;
    for width in (400..=2000_u16).rev().step_by(20) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        if cx.debug_bounds("row-more").is_some() {
            found = Some(width);
            break;
        }
    }
    found.expect("a width with Sort in ⋯");
    view.update_in(cx, Explorer::focus_toolbar);
    settle(cx);
    for _ in 0..20 {
        if keyboard_on(cx, "row-more") {
            break;
        }
        cx.simulate_keystrokes("right");
        settle(cx);
    }
    assert!(keyboard_on(cx, "row-more"));
    // GPUI presses the focused control on the release of Enter.
    cx.simulate_keystrokes("enter");
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
            cx,
        );
    });
    settle(cx);
    let labels = view
        .update(cx, |v, _| {
            v.context_menu
                .open
                .as_ref()
                .map(crate::explorer::ContextMenuForTest::labels)
        })
        .expect("Enter on ⋯ opens the folder's menu");
    let sort_by = format!("{} ›", t!("settings.sort_by"));
    assert!(labels.contains(&sort_by), "{labels:?}");
}

/// #474, #528: each pane of a split tab folds its own row, by its own width: the left pane
/// going from a five-level folder to a shallow one with the same files changes neither pane's
/// row, at any width.
#[gpui::test]
fn each_pane_folds_its_own_row(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_pair(cx, 2400.);
    let right = split(&ws, &left, cx);
    let rows = |cx: &mut VisualTestContext| {
        let left = left.update(cx, |v, _| format!("{:?}", v.row_fold));
        let right = right.update(cx, |v, _| format!("{:?}", v.row_fold));
        (left, right)
    };
    let mut folded = false;
    for width in (800..=2400_u16).rev().step_by(40) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        let deep = rows(cx);
        go(cx, &left, SHALLOW);
        let shallow = rows(cx);
        assert_eq!(deep, shallow, "{width} px: the same rows in either folder");
        folded |= left.update(cx, |v, _| v.row_fold.sort_in_more());
        go(cx, &left, ISSUE);
    }
    assert!(folded, "the left pane folded Sort on the way");
}

/// Narrows the window until the right pane of a split tab folds synchronized browsing and
/// compare into "⋯", checking on the way that Sort went first. Returns the width.
fn fold_the_right_toggles(cx: &mut VisualTestContext, right: &Entity<Explorer>) -> u16 {
    show_full_bar(cx);
    let state =
        |cx: &mut VisualTestContext| right.update(cx, |v, _| (v.row_fold, v.row_debug_for_test()));
    let mut found = None;
    for width in (600..=1800_u16).rev().step_by(10) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        let (fold, row) = state(cx);
        let at = format!("{width} px: {fold:?}; {row}");
        assert!(
            !fold.toggles_in_more() || fold.sort_in_more(),
            "Sort goes first: {at}"
        );
        if fold.toggles_in_more() {
            found = Some(width);
            break;
        }
    }
    found.expect("a width where the right pane folds its toggles")
}

/// #474: the dual pane toggles folded into "⋯" take access keys like every other row: N for
/// synchronized browsing and M for compare in English, written after the text in Chinese, and
/// the key toggles them.
#[gpui::test]
fn the_folded_toggles_take_access_keys(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1800.);
    let right = split(&ws, &left, cx);
    let width = fold_the_right_toggles(cx, &right) - 60;
    // Further in, so the Chinese texts' widths can't bring the toggles back out.
    cx.simulate_resize(size(px(f32::from(width)), px(650.)));
    settle(cx);
    let menu = |cx: &mut VisualTestContext| {
        press_row_more(cx);
        let sync = t!("compare.sync_tip").into_owned();
        let compare = t!("compare.compare_tip").into_owned();
        right
            .update(cx, |v, _| {
                v.context_menu
                    .open
                    .as_ref()
                    .map(|m| (m.key_of(&sync), m.key_of(&compare)))
            })
            .expect("⋯ opens the folder's menu")
    };

    rust_i18n::set_locale("en");
    let (sync, compare) = menu(cx);
    assert_eq!(
        sync,
        Some(('Y', t!("compare.sync_tip").into_owned())),
        "{width} px"
    );
    assert_eq!(compare, Some(('M', t!("compare.compare_tip").into_owned())));
    cx.simulate_keystrokes("y");
    settle(cx);
    assert!(
        right.update(cx, |v, _| v.context_menu.open.is_none()),
        "Y runs it"
    );
    assert!(right.update(cx, |v, _| v.pane.synced), "synchronized");

    rust_i18n::set_locale("zh-TW");
    let (sync, compare) = menu(cx);
    assert_eq!(sync, Some(('Y', "同步瀏覽(Y)".to_owned())));
    assert_eq!(compare, Some(('M', "比較資料夾(M)".to_owned())));
    cx.simulate_keystrokes("m");
    settle(cx);
    rust_i18n::set_locale("en");
    assert!(
        right.update(cx, |v, _| v.context_menu.open.is_none()),
        "M runs it"
    );
    assert!(right.update(cx, |v, _| v.pane.comparing), "comparing");
}

/// #474: in a split tab, the right pane folds Sort, then synchronized browsing and compare into
/// "⋯". The menu shows them checked while on, and they toggle as the
/// buttons do.
#[gpui::test]
fn the_dual_pane_toggles_fold_into_the_menu(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1800.);
    let right = split(&ws, &left, cx);
    let width = fold_the_right_toggles(cx, &right);
    assert!(
        cx.debug_bounds("row-more").is_some(),
        "{width} px: ⋯ holds them"
    );
    let sync = t!("compare.sync_tip").into_owned();
    let compare = t!("compare.compare_tip").into_owned();
    let menu = |cx: &mut VisualTestContext| {
        press_row_more(cx);
        right
            .update(cx, |v, _| {
                v.context_menu
                    .open
                    .as_ref()
                    .map(|m| (m.labels(), m.checked_labels()))
            })
            .expect("⋯ opens the folder's menu")
    };
    let (labels, checked) = menu(cx);
    assert!(
        labels.contains(&sync) && labels.contains(&compare),
        "{labels:?}"
    );
    assert!(!checked.contains(&sync), "off: {checked:?}");
    // Enter on synchronized browsing turns it on, as its button does, and closes the menu.
    super::popup_menus::highlight_row(cx, &sync);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        right.update(cx, |v, _| v.context_menu.open.is_none()),
        "the menu closes"
    );
    assert!(right.update(cx, |v, _| v.pane.synced), "synchronized");
    let (_, checked) = menu(cx);
    assert!(checked.contains(&sync), "on: {checked:?}");
}

/// #538: while the window narrows a frame at a time (as a resize does, or the preview pane sliding
/// in), the path bar's levels fold into "…" and the drive stays whole in every frame. The levels
/// are decided from the bar's width on the frame before, so they come out a little over; the
/// middle levels and the current folder take that, never the drive's short name.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "Windows drive letters")]
fn the_drive_stays_whole_while_the_path_folds(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 1600.);
    let drive = bounds(cx, "crumb-0").size.width;
    let mut folded = false;
    for width in (600..=1600_u16).rev().step_by(23) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        // One frame per size, as an animation draws: no settling in between.
        cx.run_until_parked();
        if bounds(cx, "path-bar").size.width < px(260.) {
            break;
        }
        let crumb = cx
            .debug_bounds("crumb-0")
            .unwrap_or_else(|| panic!("{width} px: the drive is drawn"));
        assert!(
            near(crumb.size.width, drive, 0.5),
            "{width} px: the drive is {crumb:?}, whole {drive:?}"
        );
        folded |= cx.debug_bounds("crumb-more").is_some();
    }
    assert!(folded, "the path folded on the way");
}

/// A folder right under a drive keeps its name in a split pane with the tabs in the title bar,
/// where the path bar is at its narrowest: "C: › …" said nothing (D#620). The blank end for
/// clicking gives way first, whatever the width.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "Windows drive letters")]
fn a_folder_under_the_drive_keeps_its_name(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 2400.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| st.tab_layout = crate::settings::TabLayout::Horizontal,
                cx,
            );
        });
    });
    // C: › other
    split(&ws, &left, cx);
    settle(cx);
    let whole = bounds(cx, "crumb-1").size.width;
    let mut narrowest = px(f32::MAX);
    for width in (700..=2400_u16).rev().step_by(20) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        let bar = bounds(cx, "path-bar");
        // Not even the name alone fits from there on.
        if bar.size.width < px(80.) {
            break;
        }
        let name = bounds(cx, "crumb-1");
        // Alone in the bar it has no › before it.
        let alone = cx.debug_bounds("crumb-0").is_none() && cx.debug_bounds("crumb-more").is_none();
        let needs = if alone {
            whole - crate::explorer::crumb_chevron_w()
        } else {
            whole
        };
        assert!(
            near(name.size.width, needs, 0.5),
            "{width} px: the name is {name:?} of {needs:?}, in {bar:?}"
        );
        assert!(
            name.right() <= bar.right(),
            "{width} px: {name:?} in {bar:?}"
        );
        assert!(
            bounds(cx, "path-blank").size.width >= px(8.),
            "{width} px: somewhere to click stays"
        );
        narrowest = narrowest.min(bar.size.width);
    }
    assert!(narrowest < px(215.), "as narrow as reported: {narrowest:?}");
}

/// Resizes the window and draws the way the platform does: a frame at the new size, then one
/// for each next-frame request, and no other. [`settle`] refreshes on its own, which hid a row
/// that asked for its second frame while drawing, where the request is dropped (#528).
fn resize_like_the_platform(cx: &mut VisualTestContext, width: f32) {
    cx.simulate_resize(size(px(width), px(650.)));
    cx.run_until_parked();
    for _ in 0..8 {
        if cx.update(gpui::Window::simulate_next_frame) == 0 {
            break;
        }
        cx.run_until_parked();
    }
}

/// What the pane row drew last: which of one item's buttons, "⋯", and whether the path bar
/// collapsed levels into "…".
fn row_state(cx: &mut VisualTestContext) -> ([bool; 5], bool, bool) {
    let drawn = ONE_ITEM_BUTTONS.map(|id| cx.debug_bounds(id).is_some());
    let more = cx.debug_bounds("sel-more").is_some();
    let elided = cx.debug_bounds("crumb-more").is_some();
    (drawn, more, elided)
}

/// #528: as the window narrows step by step, each step's row is laid out for its own width at
/// once, not the width before: the path bar keeps its share while any selection button is
/// drawn, and drawing more frames changes nothing. Before, the path bar and the selection were
/// laid out a resize step behind.
#[gpui::test]
fn the_pane_row_keeps_up_with_a_resize(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    select_one(cx, &view);
    for width in (600..=1600_u16).rev().step_by(25) {
        resize_like_the_platform(cx, f32::from(width));
        let now = row_state(cx);
        let (drawn, ..) = now;
        if drawn.contains(&true) {
            let path = bounds(cx, "path-bar").size.width;
            let share = view.update(cx, |v, _| v.path_bar_share_for_test());
            assert!(
                path >= share - px(0.5),
                "{width} px: buttons {drawn:?} beside a path bar {path:?} short of {share:?}"
            );
        }
        settle(cx);
        assert_eq!(
            row_state(cx),
            now,
            "{width} px: settled on the first frames"
        );
    }
}

/// #2129: going up selects the folder left, which swaps the row's info for the selection's
/// buttons and takes room from the path bar. The levels of a long path fold for the room of that
/// very frame, not the frame before, so the first frame draws what the settled row does.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "Windows drive letters")]
fn the_path_settles_in_the_frame_the_row_changes(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    for width in (700..=1600_u16).rev().step_by(30) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        view.update(cx, |v, cx| {
            v.selection.clear();
            cx.notify();
        });
        settle(cx);
        // The selection appears: one frame, as the platform draws it.
        view.update(cx, |v, cx| {
            if let Some(entry) = v.view().and_then(|entries| entries.first().cloned()) {
                v.selection.select_name(entry.name);
            }
            cx.notify();
        });
        cx.run_until_parked();
        let first = crumbs_drawn(cx);
        settle(cx);
        assert_eq!(
            crumbs_drawn(cx),
            first,
            "{width} px: the path drew what it settles on in the first frame"
        );
    }
}

/// The breadcrumbs as drawn now: where each level and the "…" are.
fn crumbs_drawn(cx: &mut VisualTestContext) -> Vec<(&'static str, Option<Bounds<Pixels>>)> {
    const PIECES: [&str; 7] = [
        "crumb-0",
        "crumb-1",
        "crumb-2",
        "crumb-3",
        "crumb-4",
        "crumb-5",
        "crumb-more",
    ];
    PIECES
        .into_iter()
        .map(|id| (id, cx.debug_bounds(id)))
        .collect()
}

/// #388, #528: the selection's buttons moved into "⋯" are still in reach from the keyboard: F6 to
/// the pane row, the arrows to "⋯", Enter opens the menu with Cut, Copy, Rename and Delete.
#[gpui::test]
fn the_folded_selection_opens_from_the_keyboard(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1000.);
    show_full_bar(cx);
    let view = split(&ws, &left, cx);
    select(cx, &view, true);
    assert!(
        cx.debug_bounds("sel-more").is_some(),
        "buttons in ⋯ at this width"
    );
    view.update_in(cx, Explorer::focus_toolbar);
    settle(cx);
    for _ in 0..20 {
        if keyboard_on(cx, "sel-more") {
            break;
        }
        cx.simulate_keystrokes("right");
        settle(cx);
    }
    assert!(keyboard_on(cx, "sel-more"));
    // GPUI presses the focused control on the release of Enter.
    cx.simulate_keystrokes("enter");
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
            cx,
        );
    });
    settle(cx);
    let labels = view
        .update(cx, |v, _| {
            v.context_menu
                .open
                .as_ref()
                .map(crate::explorer::ContextMenuForTest::labels)
        })
        .expect("Enter on ⋯ opens the selection's menu");
    let row = format!(
        "[{} {} {} {}]",
        t!("menu.cut"),
        t!("menu.copy"),
        t!("menu.rename"),
        t!("menu.delete")
    );
    assert!(labels.contains(&row), "{labels:?}");
}

/// A split pane in a small window has no room for any of the selection's buttons: they all fold
/// into "⋯", which opens the selection's menu, and the status row still says how many are
/// selected. A wide pane keeps the buttons.
#[gpui::test]
fn a_narrow_pane_folds_the_selection_actions_into_a_menu(cx: &mut TestAppContext) {
    // Wide enough for the deep path to show every level with the buttons and the view tools
    // out.
    let (ws, left, cx) = open_deep(cx, 2000.);
    show_full_bar(cx);
    cx.simulate_keystrokes("ctrl-a");
    settle(cx);
    assert!(
        cx.debug_bounds("sel-more").is_none(),
        "a wide pane keeps its buttons"
    );

    cx.simulate_resize(size(px(1000.), px(650.)));
    settle(cx);
    let right = split(&ws, &left, cx);
    cx.simulate_keystrokes("ctrl-a");
    settle(cx);
    assert!(
        [&left, &right]
            .into_iter()
            .any(|v| v.update(cx, |v, _| !v.selection.is_empty())),
        "a pane with a selection"
    );
    assert!(folded(cx), "folded");
    let actions = bounds(cx, "selection-actions");
    assert!(actions.size.width < px(100.), "only ⋯: {actions:?}");
    // Only the active pane renders its status row (with the active selection summary).
    let rows = super::status_chip::status_rows(cx);
    assert_eq!(rows.len(), 1, "active pane only: {rows:?}");
    let active_count = ws.update(cx, |ws, cx| ws.active_view().read(cx).selection.len());
    assert!(active_count > 0);
    let selected = tn!("props.n_files", active_count).into_owned();
    assert!(
        rows[0].contains(&selected),
        "the chip says {selected:?}: {rows:?}"
    );
    // Both panes may hold a selection: whichever "⋯" is pressed opens its own pane's menu.
    let menus = |cx: &mut VisualTestContext| {
        [&left, &right]
            .into_iter()
            .filter(|v| v.update(cx, |v, _| v.context_menu.open.is_some()))
            .count()
    };
    assert_eq!(menus(cx), 0);
    let more = bounds(cx, "sel-more").center();
    press(cx, more);
    assert_eq!(menus(cx), 1, "⋯ opens the selection's menu");
}

/// #179: the Sort button sits in the pane row before the view switcher, and stays in split panes
/// (where the switcher folds into the view options button), opening its own pane's flyout.
#[gpui::test]
fn the_sort_button_sits_before_the_view_switcher(cx: &mut TestAppContext) {
    let (ws, left, cx) = open_deep(cx, 1600.);
    show_full_bar(cx);
    let row = bounds(cx, "pane-row");
    let sort = bounds(cx, "sort-options");
    let options = bounds(cx, "view-options");
    assert!(sort.top() >= row.top() && sort.bottom() <= row.bottom());
    assert!(
        sort.right() <= options.left(),
        "{sort:?} before {options:?}"
    );

    let right = split(&ws, &left, cx);
    let sort = bounds(cx, "sort-options");
    press(cx, sort.center());
    let open: Vec<bool> = [&left, &right]
        .into_iter()
        .map(|v| v.update(cx, |v, _| v.sort_options.is_open()))
        .collect();
    assert_eq!(
        open.iter().filter(|o| **o).count(),
        1,
        "one pane's flyout: {open:?}"
    );
}

/// Tabs on top in conventional chrome (`compact_chrome = false`): the title row (window buttons)
/// stays on top, and the tab strip goes under it, over the panes.
#[gpui::test]
fn horizontal_tabs_go_under_the_title_row(cx: &mut TestAppContext) {
    let (ws, _view, cx) = open_deep(cx, 1000.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.compact_chrome = false;
                    st.tab_layout = crate::settings::TabLayout::Horizontal;
                },
                cx,
            );
        });
    });
    settle(cx);
    let title = bounds(cx, "title-row");
    let strip = bounds(cx, "tab-strip");
    assert_eq!(title.top(), px(0.), "the title row is on top");
    assert!(strip.top() >= title.bottom() - px(0.5), "the tabs under it");
    assert!(
        strip.left() >= title.left() - px(0.5),
        "over the panes, not the sidebar"
    );
    assert!(
        cx.debug_bounds("caption-lead").is_some(),
        "the title row has the window buttons"
    );

    // More tabs than fit: the strip scrolls, and the active tab is scrolled into view.
    let paths: Vec<String> = (0..14).map(|i| format!(r"C:\tabs\tab{i}")).collect();
    for path in &paths {
        ws.update_in(cx, |ws, window, cx| {
            let at = ws.tab_views().count();
            ws.open_tab(PathBuf::from(path), at, true, window, cx);
        });
    }
    settle(cx);
    let strip = bounds(cx, "tab-strip-tabs");
    let last = ws.update(cx, |ws, _| ws.tab_views().count() - 1);
    let tab = cx
        .debug_bounds(Box::leak(format!("tab-{last}").into_boxed_str()))
        .expect("the active tab is drawn");
    assert!(
        tab.left() >= strip.left() - px(1.) && tab.right() <= strip.right() + px(1.),
        "the active (last) tab is in view: {tab:?} in {strip:?}"
    );
}

/// Rests the mouse at `at` long enough for gpui to show the tooltip there.
fn hover_for_tooltip(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    settle(cx);
}

/// What something was just dropped on says nothing until the pointer comes back to it.
#[gpui::test]
fn no_tooltip_where_something_was_dropped(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 1200.);
    let blank = bounds(cx, "path-blank");
    let at = point(blank.center().x, blank.top() + px(4.));
    let away = point(px(600.), px(500.));
    cx.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::FileDrop(gpui::FileDropEvent::Entered {
                position: at,
                paths: gpui::ExternalPaths(vec![std::path::PathBuf::from("a.txt")].into()),
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::FileDrop(gpui::FileDropEvent::Submit { position: at }),
            cx,
        );
    });
    settle(cx);
    hover_for_tooltip(cx, at + point(px(1.), px(0.)));
    assert!(cx.debug_bounds("tooltip-card").is_none(), "just dropped");
    cx.simulate_mouse_move(away, None, Modifiers::none());
    settle(cx);
    hover_for_tooltip(cx, at + point(px(10.), px(0.)));
    assert!(cx.debug_bounds("tooltip-card").is_some(), "back again");
}

/// #246: a tooltip at the mouse starts below the pointer's arrow, not at its tip, so the arrow
/// doesn't cover it; the sidebar button's sits under the button like Back and Forward beside it.
#[gpui::test]
fn tooltips_clear_the_pointer(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 1200.);
    // The path bar's blank part: a tooltip at the mouse.
    let blank = bounds(cx, "path-blank");
    let at = point(blank.center().x, blank.top() + px(4.));
    hover_for_tooltip(cx, at);
    let card = bounds(cx, "tooltip-card");
    assert!(
        card.top() >= at.y + px(18.),
        "below the arrow: mouse {:?}, tooltip {:?}",
        at.y,
        card.top()
    );
    cx.simulate_mouse_move(point(px(600.), px(500.)), None, Modifiers::none());
    settle(cx);

    // The sidebar button (when shown): under the button wherever the mouse is on it.
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(crate::layout::show_all_nav, cx);
        });
    });
    settle(cx);
    let button = bounds(cx, "sidebar-toggle");
    for at in [
        point(button.center().x, button.top() + px(2.)),
        point(button.right() - px(2.), button.bottom() - px(2.)),
    ] {
        hover_for_tooltip(cx, at);
        let card = bounds(cx, "tooltip-card");
        assert!(
            near(card.top(), button.bottom() + theme::s_8(), 1.),
            "under the button: button {:?}, tooltip {:?}",
            button.bottom(),
            card.top()
        );
        cx.simulate_mouse_move(point(px(600.), px(500.)), None, Modifiers::none());
        settle(cx);
    }
}

/// A pointer that jumps off a button and out of the window takes the button's tooltip with it, and
/// none comes up for a button it had left before its tooltip was due. Nothing in the window was
/// moved over on the way out, so only the window's "the pointer is gone" tells.
#[gpui::test]
fn a_tooltip_goes_when_the_pointer_leaves_the_window(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 1200.);
    let button = bounds(cx, "pane-menu").center();
    let leave = |cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::MouseExitEvent {
            position: button,
            ..Default::default()
        });
        settle(cx);
    };
    hover_for_tooltip(cx, button);
    assert!(cx.debug_bounds("tooltip-card").is_some(), "over the button");
    leave(cx);
    assert!(cx.debug_bounds("tooltip-card").is_none(), "gone with it");

    cx.simulate_mouse_move(button, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    leave(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1500));
    settle(cx);
    assert!(cx.debug_bounds("tooltip-card").is_none(), "left too soon");

    hover_for_tooltip(cx, button);
    assert!(cx.debug_bounds("tooltip-card").is_some(), "back over it");
}

/// The search box's placeholder always starts with the same verb, whatever the scope (#388): the
/// folder shown, the subfolders of it, the whole PC. The shortcut hint stays on the folder one.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn the_search_placeholder_follows_the_scope(cx: &mut TestAppContext) {
    use crate::explorer::scope::Scope;
    rust_i18n::set_locale("en");
    let (_ws, view, cx) = open_deep(cx, 1600.);
    cx.simulate_keystrokes("alt-shift-f");
    settle(cx);
    // A screen reader names the box by the placeholder it shows.
    let shown = |cx: &mut VisualTestContext| {
        settle(cx);
        super::search::search_box_name(cx)
    };
    assert_eq!(shown(cx), "Search reports (Alt+Shift+F)");
    view.update(cx, |v, cx| v.set_scope(Scope::Subfolders, cx));
    assert_eq!(shown(cx), "Search subfolders of reports");
    view.update(cx, |v, cx| v.set_scope(Scope::Computer, cx));
    assert_eq!(shown(cx), "Search this PC");
    view.update(cx, |v, cx| v.set_scope(Scope::Here, cx));
    assert_eq!(shown(cx), "Search reports (Alt+Shift+F)");

    // Other languages go through the same function; only the verb and the wording differ.
    let in_zh = |cx: &mut VisualTestContext, scope: Scope, locale: &str| {
        view.update(cx, |v, cx| {
            v.set_scope(scope, cx);
            v.filter_placeholder(locale, false, cx)
        })
    };
    assert_eq!(
        in_zh(cx, Scope::Here, "zh-TW"),
        "搜尋「reports」（Alt+Shift+F）"
    );
    assert_eq!(
        in_zh(cx, Scope::Subfolders, "zh-TW"),
        "搜尋「reports」的子資料夾"
    );
    assert_eq!(in_zh(cx, Scope::Computer, "zh-TW"), "搜尋整台電腦");
    assert_eq!(
        in_zh(cx, Scope::Here, "zh-CN"),
        "搜索“reports”（Alt+Shift+F）"
    );
    assert_eq!(in_zh(cx, Scope::Computer, "zh-CN"), "搜索整台电脑");
}

#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn dragging_in_the_search_box_while_typing_selects_text(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1600.);
    cx.dispatch_action(FocusFilter);
    cx.simulate_input("quarterly budget");
    settle(cx);
    let input = view.update(cx, |v, _| v.filter_input_for_test());
    // From past the text's end back over it.
    let search = bounds(cx, "filter-box");
    let from = search.center();
    let to = from - point(search.size.width * 0.4, px(0.));
    cx.set_drag_threshold(size(px(4.), px(4.)));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    settle(cx);
    assert_eq!(cx.window_moves(), 0);
    assert!(searching(cx, &view));
    assert!(!input.read_with(cx, |i, _| i.selection().is_empty()));
}

/// #806: a split tab whose active side is in the column view previews in that side's own last
/// column only; no shared preview is drawn beside it to say so. Back in another view, the shared
/// preview is back.
#[gpui::test]
fn the_column_view_side_of_a_split_has_no_shared_preview(cx: &mut TestAppContext) {
    use crate::explorer::ViewMode;
    let (ws, left, cx) = open_deep(cx, 1700.);
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.preview_pane = true, cx));
    });
    let right = split(&ws, &left, cx);
    settle(cx);
    assert!(
        ws.update(cx, |ws, _| ws.shared_preview_for_test())
            .is_some(),
        "the details view gets the shared preview"
    );
    right.update(cx, |v, cx| v.pick_view_mode(ViewMode::Columns, cx));
    settle(cx);
    assert!(
        ws.update(cx, |ws, _| ws.shared_preview_for_test())
            .is_none(),
        "the column view previews in its own last column"
    );
    assert!(cx.debug_bounds("shared-preview").is_none());

    right.update(cx, |v, cx| v.pick_view_mode(ViewMode::Details, cx));
    settle(cx);
    assert!(
        ws.update(cx, |ws, _| ws.shared_preview_for_test())
            .is_some(),
        "back in the details view, the shared preview is back"
    );
}

/// #2385: a selection keeps "New folder" in the pane row, in every view and in both panes of a
/// split, and it creates in the folder shown.
#[gpui::test]
fn a_selection_keeps_the_new_folder_button(cx: &mut TestAppContext) {
    use crate::explorer::ViewMode;
    let fs = FakeFs::new();
    fs.insert_many(DEEP, 3);
    fs.insert_many(OTHER, 2);
    let shell = Arc::new(FakeShell::default());
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::clone(&shell) as _, DEEP);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DEEP));
    cx.simulate_resize(size(px(2400.), px(650.)));
    show_full_bar(cx);
    for mode in [
        ViewMode::Details,
        ViewMode::List,
        ViewMode::Icons,
        ViewMode::Columns,
        ViewMode::Photos,
    ] {
        view.update(cx, |v, cx| v.pick_view_mode(mode, cx));
        settle(cx);
        select_one(cx, &view);
        assert!(cx.debug_bounds("sel-delete").is_some(), "{mode:?}");
        assert!(
            bounds(cx, "new-folder").right() <= bounds(cx, "sel-open").left(),
            "{mode:?}: before the selection's buttons"
        );
    }
    let at = bounds(cx, "new-folder").center();
    press(cx, at);
    // Made on a thread of its own.
    wait_shell_in(cx, "the folder is made", || !shell.ops().is_empty());
    assert!(
        matches!(
            shell.ops().as_slice(),
            [FileOp::NewFolder { parent, .. }] if parent.as_path() == std::path::Path::new(DEEP)
        ),
        "{:?}",
        shell.ops()
    );

    view.update(cx, |v, cx| v.pick_view_mode(ViewMode::Details, cx));
    let right = split(&ws, &view, cx);
    // The right pane, whose selectors are the ones found, has Copy to/Move to after it.
    select(cx, &view, false);
    select_one(cx, &right);
    let new_folder = bounds(cx, "new-folder");
    assert!(new_folder.left() > px(1200.), "{new_folder:?}");
    assert!(new_folder.right() <= bounds(cx, "sel-copy-peer").left());
}

/// #2385: with no room, "New folder" goes into "⋯" before any of the selection's buttons, and the
/// menu "⋯" opens offers it.
#[gpui::test]
fn the_new_folder_button_folds_first_and_is_in_the_menu(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 2200.);
    show_full_bar(cx);
    let mut folded_alone = false;
    for width in (400..=2200_u16).rev().step_by(10) {
        cx.simulate_resize(size(px(f32::from(width)), px(650.)));
        settle(cx);
        select_one(cx, &view);
        let new_folder = cx.debug_bounds("new-folder").is_some();
        let open = cx.debug_bounds("sel-open").is_some();
        assert!(!new_folder || open, "{width} px: New folder goes first");
        if !new_folder {
            folded_alone = true;
            break;
        }
    }
    assert!(folded_alone, "some width folds it");
    let more = bounds(cx, "sel-more").center();
    press(cx, more);
    let labels = view
        .update(cx, |v, _| {
            v.context_menu
                .open
                .as_ref()
                .map(crate::explorer::ContextMenuForTest::labels)
        })
        .expect("⋯ opens the selection's menu");
    let new_folder = t!("ctx.new_folder").into_owned();
    assert!(labels.contains(&new_folder), "{labels:?}");
}

/// Default minimal pane top bar (#369): renders only Back, Forward, Up, the full-width filepath
/// bar, and the trailing hamburger menu button — no inline action/sort/view/preview/split buttons,
/// even with a selection — and the filepath bar expands across all freed horizontal space.
#[gpui::test]
fn minimal_top_bar_shows_only_nav_path_and_hamburger_by_default(cx: &mut TestAppContext) {
    const HIDDEN_BY_DEFAULT: [&str; 18] = [
        "new-folder",
        "paste",
        "sel-open",
        "sel-cut",
        "sel-copy",
        "sel-rename",
        "sel-delete",
        "sort-options",
        "view-switcher",
        "view-options",
        "toggle-preview",
        "toggle-split",
        "row-more",
        "sel-more",
        "selection-actions",
        "refresh",
        "edit-layout",
        "sidebar-toggle",
    ];
    let (_ws, view, cx) = open_deep(cx, 1400.);
    let nav = bounds(cx, "pane-nav");
    let up = bounds(cx, "up");
    let path = bounds(cx, "path-bar");
    let menu = bounds(cx, "pane-menu");
    let row = bounds(cx, "pane-row");

    // Left-to-right order: [Back, Forward] [Up] [Full-width Path Bar] [Hamburger Menu].
    assert!(nav.right() <= up.left() + px(1.), "{nav:?} {up:?}");
    assert!(up.right() <= path.left() + px(1.), "{up:?} {path:?}");
    assert!(path.right() <= menu.left() + px(1.), "{path:?} {menu:?}");
    assert!(menu.right() <= row.right() + px(1.), "{menu:?} {row:?}");

    // None of the removed inline action/view/pane buttons appear by default.
    for id in HIDDEN_BY_DEFAULT {
        assert!(cx.debug_bounds(id).is_none(), "{id} should stay hidden");
    }

    // Even with items selected, the minimal bar stays uncluttered.
    select_one(cx, &view);
    for id in HIDDEN_BY_DEFAULT {
        assert!(
            cx.debug_bounds(id).is_none(),
            "{id} should stay hidden with a selection"
        );
    }

    // Full path-bar width: spans all freed horizontal room (substantially wider than with all
    // inline buttons shown).
    let minimal_path_w = bounds(cx, "path-bar").size.width;
    assert!(
        minimal_path_w >= row.size.width - px(100.),
        "path bar spans freed width: path {minimal_path_w:?}, row {:?}",
        row.size.width
    );
    show_full_bar(cx);
    let full_bar_path_w = bounds(cx, "path-bar").size.width;
    assert!(
        minimal_path_w > full_bar_path_w + px(200.),
        "minimal bar frees width for path bar: {minimal_path_w:?} vs {full_bar_path_w:?}"
    );
}

/// The compact trailing hamburger button opens a keyboard-accessible menu exposing every action
/// previously on the top bar (folder/selection actions, Sort, View modes, Preview, Split, Refresh,
/// Edit layout) with live active-state checkmarks.
#[gpui::test]
fn hamburger_menu_exposes_top_bar_actions_and_active_states(cx: &mut TestAppContext) {
    let (ws, view, cx) = open_deep(cx, 1400.);
    let open_hamburger = |cx: &mut VisualTestContext| {
        let menu_btn = bounds(cx, "pane-menu").center();
        press(cx, menu_btn);
        view.update(cx, |v, _| {
            v.context_menu
                .open
                .as_ref()
                .map(|m| (m.labels(), m.checked_labels()))
        })
        .expect("hamburger button opens the pane menu")
    };

    // With nothing selected: New folder, Paste, Sort by, View, Preview, Split, Refresh, Edit layout.
    let (labels, checked) = open_hamburger(cx);
    let new_folder = t!("ctx.new_folder").into_owned();
    let paste = t!("menu.paste").into_owned();
    let sort_sub = format!("{} ›", t!("settings.sort_by"));
    let view_sub = format!("{} ›", t!("menu.view"));
    let preview = t!("settings.preview").into_owned();
    let split_label = t!("layout.split").into_owned();
    let refresh = t!("nav.refresh").into_owned();
    let edit_layout = t!("layout.edit_menu").into_owned();
    for expected in [
        &new_folder,
        &paste,
        &sort_sub,
        &view_sub,
        &preview,
        &split_label,
        &refresh,
        &edit_layout,
    ] {
        assert!(
            labels.contains(expected),
            "missing {expected:?} in {labels:?}"
        );
    }
    assert!(!checked.contains(&preview));
    assert!(!checked.contains(&split_label));

    // Toggle Preview pane from the hamburger menu and verify checked indicator updates.
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::TogglePreview, window, cx);
    });
    settle(cx);
    assert!(settings(cx).preview_pane);
    let (_labels, checked) = open_hamburger(cx);
    assert!(checked.contains(&preview), "Preview checked: {checked:?}");

    // Toggle Split view from the hamburger menu and verify active state & dual-pane options.
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::ToggleSplit, window, cx);
    });
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.pane_views().len()), 2);
    let right = ws.update(cx, |ws, _| ws.pane_views()[1].clone());
    right.update(cx, |e, cx| {
        e.navigate(PathBuf::from(OTHER), NavKind::New, cx);
    });
    wait_until(cx, &right, "right pane", loaded(OTHER));
    settle(cx);
    // Close split back to single pane before selection & keyboard checks.
    view.update_in(cx, |v, window, cx| {
        v.open_pane_menu(point(px(400.), px(100.)), window, cx);
    });
    settle(cx);
    let checked = view
        .update(cx, |v, _| {
            v.context_menu
                .open
                .as_ref()
                .map(crate::explorer::ContextMenuForTest::checked_labels)
        })
        .expect("pane menu open");
    assert!(checked.contains(&split_label), "Split checked: {checked:?}");
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::ToggleSplit, window, cx);
    });
    settle(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.pane_views().len()), 1);

    // With a file selected: Open, Cut, Copy, Rename, Delete, New folder are all in the menu.
    select_one(cx, &view);
    let (labels, _) = open_hamburger(cx);
    for expected in [
        t!("sel.open").into_owned(),
        t!("sel.cut").into_owned(),
        t!("sel.copy").into_owned(),
        t!("sel.rename").into_owned(),
        t!("sel.delete").into_owned(),
        new_folder,
    ] {
        assert!(
            labels.contains(&expected),
            "missing {expected:?} in {labels:?}"
        );
    }
    cx.simulate_keystrokes("escape");
    settle(cx);
}

/// The trailing hamburger button is reachable from the keyboard (F6 / toolbar navigation + Enter),
/// and "Edit layout…" inside it opens the layout editor.
#[gpui::test]
fn hamburger_menu_is_reachable_from_keyboard_and_opens_layout_editor(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1400.);
    view.update_in(cx, Explorer::focus_toolbar);
    settle(cx);
    for _ in 0..10 {
        if keyboard_on(cx, "pane-menu") {
            break;
        }
        cx.simulate_keystrokes("right");
        settle(cx);
    }
    assert!(keyboard_on(cx, "pane-menu"), "keyboard reaches pane-menu");
    cx.simulate_keystrokes("enter");
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
            cx,
        );
    });
    settle(cx);
    assert!(
        view.update(cx, |v, _| v.context_menu.open.is_some()),
        "Enter on pane-menu opens the hamburger menu"
    );
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::EditLayout, window, cx);
    });
    settle(cx);
    assert!(
        cx.debug_bounds("layout-editor").is_some(),
        "Edit layout opens from hamburger menu"
    );
}

/// Preserves search functionality (title-row search and tabs-in-title-bar path search) and
/// existing toolbar customization (unhiding specific inline buttons and resetting back to minimal).
#[gpui::test]
fn toolbar_customization_and_search_work_with_minimal_top_bar(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1400.);

    // No persistent top-bar search input; Alt+Shift+F opens the popup search and focuses its input.
    assert!(cx.debug_bounds("filter-box").is_none());
    cx.simulate_keystrokes("alt-shift-f");
    settle(cx);
    assert!(cx.debug_bounds("filter-box").is_some());
    assert!(searching(cx, &view));
    view.update_in(cx, Explorer::cancel_path_edit);
    settle(cx);

    // Customizing the pane bar: unhiding Sort and Preview restores them inline beside the path bar
    // and hamburger menu, and resetting restores the minimal default.
    assert!(cx.debug_bounds("sort-options").is_none());
    assert!(cx.debug_bounds("toggle-preview").is_none());
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    crate::layout::set_hidden(st, crate::layout::Item::Sort, false);
                    crate::layout::set_hidden(st, crate::layout::Item::Preview, false);
                },
                cx,
            );
        });
    });
    settle(cx);
    assert!(cx.debug_bounds("sort-options").is_some());
    assert!(cx.debug_bounds("toggle-preview").is_some());
    assert!(cx.debug_bounds("pane-menu").is_some());
    assert!(
        cx.debug_bounds("new-folder").is_none(),
        "still hidden unless unhidden"
    );

    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    let _ = crate::layout::reset(st, crate::layout::Area::PaneBar);
                },
                cx,
            );
        });
    });
    settle(cx);
    assert!(cx.debug_bounds("sort-options").is_none());
    assert!(cx.debug_bounds("toggle-preview").is_none());
    assert!(cx.debug_bounds("pane-menu").is_some());
}

/// The sidebar collapse button is hidden from the top-left by default (available from the pane
/// hamburger menu instead), and when unhidden via layout customization it stacks directly to the
/// right of the left-aligned sidebar top buttons rather than floating to the right edge.
#[gpui::test]
fn sidebar_toggle_is_stacked_left_beside_top_row_buttons(cx: &mut TestAppContext) {
    let (_ws, _view, cx) = open_deep(cx, 1400.);
    assert!(cx.debug_bounds("refresh").is_none());
    assert!(cx.debug_bounds("edit-layout").is_none());
    assert!(cx.debug_bounds("sidebar-toggle").is_none());

    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(crate::layout::show_all_nav, cx);
        });
    });
    settle(cx);

    let refresh = bounds(cx, "refresh");
    let edit = bounds(cx, "edit-layout");
    let toggle = bounds(cx, "sidebar-toggle");
    let button_gap = edit.left() - refresh.right();
    let toggle_gap = toggle.left() - edit.right();
    assert!(
        near(toggle_gap, button_gap, 1.),
        "sidebar-toggle should stack beside edit-layout (button_gap={button_gap:?}, toggle_gap={toggle_gap:?})"
    );
}

/// Clicking the hamburger menu button toggles the menu: opening it on the first click, closing it
/// when clicked again while open (instead of immediately re-opening), and re-opening on the next
/// click. Also exposes Collapse/Expand sidebar inside the hamburger menu and toggles the sidebar.
#[gpui::test]
fn hamburger_menu_toggles_on_click_and_toggles_sidebar(cx: &mut TestAppContext) {
    let (_ws, view, cx) = open_deep(cx, 1400.);
    let menu_btn = bounds(cx, "pane-menu").center();

    // First click opens the hamburger menu.
    cx.simulate_click(menu_btn, Modifiers::none());
    settle(cx);
    let labels = view.update(cx, |v, _| {
        v.context_menu
            .open
            .as_ref()
            .expect("hamburger menu open")
            .labels_at(0)
    });
    let collapse = t!("sidebar.collapse").into_owned();
    let expand = t!("sidebar.expand").into_owned();
    assert!(
        labels.contains(&collapse),
        "missing Collapse sidebar in {labels:?}"
    );
    assert!(
        labels.contains(&t!("nav.refresh").into_owned()),
        "missing Refresh in {labels:?}"
    );
    assert!(
        labels.contains(&t!("layout.edit_menu").into_owned()),
        "missing Edit layout in {labels:?}"
    );

    // Second click on the hamburger button while open closes the menu instead of re-opening it.
    cx.simulate_click(menu_btn, Modifiers::none());
    settle(cx);
    assert!(
        view.update(cx, |v, _| v.context_menu.open.is_none()),
        "clicking pane-menu while open should close the menu"
    );

    // Third click re-opens the menu.
    cx.simulate_click(menu_btn, Modifiers::none());
    settle(cx);
    assert!(
        view.update(cx, |v, _| v.context_menu.open.is_some()),
        "clicking pane-menu after closing should re-open it"
    );

    // Running ToggleSidebar from the hamburger menu hides the sidebar to 0 px, and re-opening
    // shows "Expand sidebar" which restores it.
    assert!(theme::sidebar_full_width() > px(0.));
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::ToggleSidebar, window, cx);
    });
    settle(cx);
    assert_eq!(theme::sidebar_full_width(), px(0.));

    cx.simulate_click(menu_btn, Modifiers::none());
    settle(cx);
    let labels = view.update(cx, |v, _| {
        v.context_menu
            .open
            .as_ref()
            .expect("hamburger menu open after hiding sidebar")
            .labels_at(0)
    });
    assert!(
        labels.contains(&expand),
        "missing Expand sidebar in {labels:?}"
    );
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::ToggleSidebar, window, cx);
    });
    settle(cx);
    assert!(theme::sidebar_full_width() > px(0.));
}

/// Regression (Critical #1): "Paste" from the pane hamburger menu must paste into the current
/// folder (matching Ctrl+V), NOT silently paste into a selected subfolder.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn hamburger_paste_pastes_into_current_folder_not_selected_subfolder(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\src", vec![file("clip.txt", 4)]);
    fs.insert_dir(r"C:\work", vec![dir("sub"), file("a.txt", 1)]);
    fs.insert_dir(r"C:\work\sub", vec![]);
    let shell = Arc::new(FakeShell::default());
    *shell.clipboard.lock() = Some((
        crate::shell::ClipboardFiles {
            paths: vec![PathBuf::from(r"C:\src\clip.txt")],
            cut: false,
        },
        1,
    ));
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::clone(&shell), r"C:\work");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\work"));
    cx.simulate_resize(size(px(1200.), px(700.)));
    settle(cx);

    // Select subfolder `sub` (row 0), open hamburger menu, and invoke Paste.
    let row0 = bounds(cx, "row-0").center();
    cx.simulate_click(row0, Modifiers::none());
    settle(cx);
    let menu_btn = bounds(cx, "pane-menu").center();
    cx.simulate_click(menu_btn, Modifiers::none());
    settle(cx);
    view.update_in(cx, |v, window, cx| {
        v.run_menu_command(crate::explorer::MenuCommand::Paste, window, cx);
    });
    wait_shell("paste op recorded", || !shell.ops().is_empty());

    assert_eq!(
        shell.ops(),
        [FileOp::Copy {
            sources: vec![PathBuf::from(r"C:\src\clip.txt")],
            dest: PathBuf::from(r"C:\work"),
        }],
        "hamburger Paste must target current folder C:\\work, not selected subfolder C:\\work\\sub"
    );
}

/// Regression (Critical #2): clicking the hamburger menu button on an inactive split pane must
/// activate that pane so Workspace active pane and keyboard focus stay in sync.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn hamburger_click_on_inactive_split_pane_activates_pane(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\left", vec![file("l.txt", 1)]);
    fs.insert_dir(r"C:\right", vec![file("r.txt", 1)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), r"C:\left");
    let left = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &left, "load left", loaded(r"C:\left"));
    cx.simulate_resize(size(px(1400.), px(700.)));
    left.update(cx, |_, cx| cx.emit(ExplorerEvent::ToggleSplit));
    cx.run_until_parked();
    let right = ws.update(cx, |ws, _| ws.pane_views()[1].clone());
    right.update(cx, |v, cx| {
        v.navigate(PathBuf::from(r"C:\right"), NavKind::New, cx);
    });
    wait_until(cx, &right, "load right", loaded(r"C:\right"));

    // Focus the left pane so the right pane is inactive.
    let left_pt = gpui::point(px(350.), px(350.));
    cx.simulate_click(left_pt, Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.active_view().entity_id()),
        left.entity_id(),
        "left pane starts active"
    );

    // Click the right pane's hamburger button (`debug_bounds("pane-menu")` returns the last-drawn
    // pane, i.e. the right pane).
    let right_menu = bounds(cx, "pane-menu").center();
    cx.simulate_click(right_menu, Modifiers::none());
    settle(cx);
    assert_eq!(
        ws.update(cx, |ws, _| ws.active_view().entity_id()),
        right.entity_id(),
        "clicking right pane hamburger button activates the right pane"
    );
}

/// Regression (Major): opening the pane hamburger menu from the keyboard (`toggle_pane_menu`)
/// highlights the first selectable row and returns focus to the toolbar on Escape.
#[gpui::test]
fn keyboard_hamburger_menu_highlights_first_row_and_returns_focus_on_escape(
    cx: &mut TestAppContext,
) {
    let (_ws, view, cx) = open_deep(cx, 1200.);
    screen::connect(cx);
    view.update_in(cx, |v, window, cx| {
        v.toggle_pane_menu(gpui::point(px(900.), px(60.)), window, cx);
    });
    settle(cx);

    // First selectable item is immediately focused for keyboard / screen-reader users.
    let focused_role = screen::Screen::read(cx)
        .focused()
        .map(|n| n.role().to_owned());
    assert_eq!(
        focused_role.as_deref(),
        Some("MenuItem"),
        "keyboard-opened hamburger menu highlights first selectable item"
    );

    // Pressing Escape returns focus to the toolbar rather than dropping to the file list.
    cx.simulate_keystrokes("escape");
    settle(cx);
    let in_list = cx.update(|window, cx| {
        use gpui::Focusable as _;
        view.read(cx).focus_handle(cx).is_focused(window)
    });
    assert!(
        !in_list,
        "Escape from keyboard-opened hamburger menu returns focus to toolbar, not file list"
    );
}

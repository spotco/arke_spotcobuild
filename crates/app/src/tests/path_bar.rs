// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests: the path bar: typed paths, suggestions, its menu and commands.

use super::*;
use crate::settings::SettingsStore;

/// Whether a path is being typed: the address bar holds a text field in place of the folder's
/// levels, as a screen reader finds it.
pub(super) fn editing_path(cx: &mut VisualTestContext) -> bool {
    screen::connect(cx);
    let screen = screen::Screen::read(cx);
    let address = t!("a11y.address");
    screen
        .with_role("Toolbar")
        .filter(|bar| bar.label() == address)
        .any(|bar| bar.descendants().iter().any(|n| n.role() == "TextInput"))
}

/// The folder levels the address bar shows, left to right, as a screen reader reads them (the
/// links in it; the levels folded into "…" aren't among them).
pub(super) fn crumbs(cx: &mut VisualTestContext) -> Vec<String> {
    screen::connect(cx);
    let screen = screen::Screen::read(cx);
    let address = t!("a11y.address");
    screen
        .in_order()
        .into_iter()
        .filter(|bar| bar.role() == "Toolbar" && bar.label() == address)
        .flat_map(|bar| bar.descendants())
        .filter(|n| n.role() == "Link")
        .map(|n| n.label().to_owned())
        .collect()
}

/// #1627: a web page's address goes to the browser, as in File Explorer, as it was typed. Arke
/// doesn't take it for a WebDAV folder, and asks that site for nothing, also while it is typed. A
/// saved WebDAV server's address and one with a user name still open here.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn a_web_address_opens_in_the_browser(cx: &mut TestAppContext) {
    let opened = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| crate::workspace::update_page::opened_urls_for_test(cx))
    };
    let fs = FakeFs::new();
    fs.insert_many(r"C:\home", 1);
    for dav in [
        "https://nas.example.com/files",
        "https://u@box.example.com/d",
    ] {
        fs.insert_many(dav, 2);
    }
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\home");
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.save_remote_place(crate::settings::RemotePlace {
                        url: PathBuf::from("https://nas.example.com"),
                        key_file: None,
                        other: serde_json::Map::default(),
                    });
                },
                cx,
            );
        });
    });

    let page = "https://pan.example.com/d/tools/a%20b-1.39.7z?sign=x%25y&t=1#top";
    cx.dispatch_action(FocusPathBar);
    cx.simulate_input(page);
    // Long enough for a folder to be listed for the suggestions.
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    view.read_with(cx, |v, _| {
        let from = v.suggestions_from();
        assert!(
            !from.is_some_and(arke_core::remote::is_remote),
            "asked the site for its folders: {from:?}"
        );
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(opened(cx), [page]);
    assert!(!editing_path(cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.current_path(), Some(Path::new(r"C:\home")));
        assert!(v.error.is_none() && v.failed.is_none());
    });

    for dav in [
        "https://nas.example.com/files",
        "https://u@box.example.com/d",
    ] {
        cx.dispatch_action(FocusPathBar);
        cx.simulate_input(dav);
        cx.simulate_keystrokes("enter");
        wait_until(cx, &view, dav, loaded(dav));
    }
    assert_eq!(opened(cx).len(), 1, "no browser for those");
}

#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn path_bar_expands_environment_variables(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\home", 1);
    fs.insert_many(r"C:\home\Desktop", 4);
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\");
    cx.dispatch_action(FocusPathBar);
    cx.simulate_input(r"%HOME%\Desktop");
    cx.simulate_keystrokes("enter");
    wait_until(
        cx,
        &view,
        "path with environment variable",
        loaded(r"C:\home\Desktop"),
    );
}

/// Path bar autocomplete lists matching folders (not files); Down selects, Tab completes, Enter
/// goes.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn path_bar_suggests_folders(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        r"C:\p",
        vec![
            dir("Docs"),
            dir("Downloads"),
            dir("music"),
            file("do.txt", 1),
        ],
    );
    fs.insert_many(r"C:\p\Docs", 1);
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\p");
    wait_until(cx, &view, "load", loaded(r"C:\p"));
    cx.simulate_keystrokes("ctrl-l");
    assert!(super::path_bar::editing_path(cx));
    cx.simulate_input(r"C:\p\do");
    wait_until(cx, &view, "suggestions", |v| {
        v.suggestion_names() == ["Docs", "Downloads"]
    });
    cx.simulate_keystrokes("down tab");
    assert_eq!(view.update(cx, |v, cx| v.path_text(cx)), r"C:\p\Docs\");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "go", loaded(r"C:\p\Docs"));
    assert!(!super::path_bar::editing_path(cx));
}

/// #2571: Tab after a folder's whole name goes on into it, listing what's in it, rather than
/// moving to the next button, or completing a longer name that starts the same.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn tab_after_a_whole_name_goes_on_into_the_folder(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(
        r"C:\p",
        vec![dir("Docs"), dir("Docs (old)"), dir("Offline")],
    );
    fs.insert_dir(r"C:\p\Docs", vec![dir("letters")]);
    fs.insert_dir(r"C:\p\Offline", vec![dir("cache")]);
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\p");
    wait_until(cx, &view, "load", loaded(r"C:\p"));
    cx.simulate_keystrokes("ctrl-l");
    cx.simulate_input(r"C:\p\offline");
    wait_until(cx, &view, "the folder is listed", |v| {
        v.suggestions_from() == Some(Path::new(r"C:\p"))
    });
    cx.simulate_keystrokes("tab");
    assert_eq!(view.update(cx, |v, cx| v.path_text(cx)), r"C:\p\Offline\");
    wait_until(cx, &view, "what's in it", |v| {
        v.suggestion_names() == ["cache"]
    });

    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(r"C:\p\docs");
    wait_until(cx, &view, "the longer name", |v| {
        v.suggestion_names() == ["Docs (old)"]
    });
    cx.simulate_keystrokes("tab");
    assert_eq!(view.update(cx, |v, cx| v.path_text(cx)), r"C:\p\Docs\");
    wait_until(cx, &view, "what's in it", |v| {
        v.suggestion_names() == ["letters"]
    });
}

/// Ctrl+Shift+C copies selected paths quoted, one per line, or the current folder if nothing is
/// selected (network locations start with \). The path bar menu has copy address (unquoted), copy
/// as path, edit address and clear history.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "UNC paths")]
fn copy_as_path_and_the_path_bar_menu(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"\\nas\share", vec![file("a.txt", 1), file("b.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"\\nas\share");
    wait_until(cx, &view, "load", loaded(r"\\nas\share"));
    let copied = |shell: &FakeShell| shell.clipboard_text.lock().clone();

    // Nothing selected: the current folder.
    cx.simulate_keystrokes("ctrl-shift-c");
    wait_shell("copy", || copied(&shell).is_some());
    assert_eq!(copied(&shell).as_deref(), Some(r#""\\nas\share""#));

    // Two selected: one per line.
    *shell.clipboard_text.lock() = None;
    cx.simulate_keystrokes("down shift-down ctrl-shift-c");
    wait_shell("copy selection", || copied(&shell).is_some());
    assert_eq!(
        copied(&shell).as_deref(),
        Some(concat!(
            r#""\\nas\share\a.txt""#,
            "\r\n",
            r#""\\nas\share\b.txt""#
        ))
    );

    // Path bar context menu.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_path_menu(gpui::point(gpui::px(300.), gpui::px(20.)), window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(
        menu_labels(&view, cx).unwrap(),
        [
            t!("menu.copy_address"),
            t!("menu.copy_as_path"),
            t!("menu.edit_address"),
            "—".into(),
            t!("menu.clear_history"),
        ]
    );
    *shell.clipboard_text.lock() = None;
    run_command(&view, cx, MenuCommand::CopyAddress);
    wait_shell("copy address", || copied(&shell).is_some());
    assert_eq!(
        copied(&shell).as_deref(),
        Some(r"\\nas\share"),
        "address should not be quoted"
    );

    cx.update(|_, cx| {
        SettingsStore::global(cx)
            .read(cx)
            .state
            .change(|st| st.recent = vec![PathBuf::from(r"C:\x")]);
    });
    let open_menu = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.open_path_menu(gpui::point(gpui::px(300.), gpui::px(20.)), window, cx);
            });
        });
    };
    open_menu(cx);
    run_command(&view, cx, MenuCommand::ClearHistory);
    cx.update(|_, cx| {
        assert!(
            SettingsStore::global(cx)
                .read(cx)
                .state
                .get()
                .recent
                .is_empty()
        );
    });
    open_menu(cx);
    run_command(&view, cx, MenuCommand::EditAddress);
    assert!(super::path_bar::editing_path(cx));
}

/// Commands like cmd, powershell or `code .` typed in the path bar run in the current folder (like
/// Explorer). A name matching a subfolder navigates into it instead.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn typing_a_command_in_the_path_bar_runs_it_here(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\p", vec![dir("docs"), file("a.txt", 1)]);
    fs.insert_dir(r"C:\p\docs", vec![]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\p");
    wait_until(cx, &view, "load", loaded(r"C:\p"));
    let ran = |shell: &FakeShell| shell.ran.lock().clone();

    cx.dispatch_action(FocusPathBar);
    cx.simulate_input("cmd");
    cx.simulate_keystrokes("enter");
    wait_shell("run cmd", || !ran(&shell).is_empty());
    assert_eq!(ran(&shell), [("cmd".to_string(), PathBuf::from(r"C:\p"))]);
    assert!(!super::path_bar::editing_path(cx));

    cx.dispatch_action(FocusPathBar);
    cx.simulate_input("code .");
    cx.simulate_keystrokes("enter");
    wait_shell("run code", || ran(&shell).len() == 2);
    assert_eq!(ran(&shell)[1].0, "code .");

    // A folder name navigates in instead of running.
    cx.dispatch_action(FocusPathBar);
    cx.simulate_input("docs");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "enter docs", loaded(r"C:\p\docs"));
    assert_eq!(ran(&shell).len(), 2);
}

/// #504: a place only File Explorer shows (a Control Panel page typed as Explorer shows it, a
/// `shell:` folder, a `::{CLSID}` object) is handed to File Explorer as typed; the folder stays.
/// Names that are in this folder never ask the shell.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn shell_places_typed_in_the_path_bar_open_in_file_explorer(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\p", vec![dir("docs")]);
    fs.insert_dir(r"C:\p\docs", vec![]);
    let shell = Arc::new(FakeShell::default());
    let panel = r"Control Panel\Network and Internet\Network Connections";
    shell.namespace_paths.lock().push(panel.to_owned());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\p");
    wait_until(cx, &view, "load", loaded(r"C:\p"));
    let opened = |shell: &FakeShell| shell.namespace_opened.lock().clone();

    cx.dispatch_action(FocusPathBar);
    cx.simulate_input(panel);
    cx.simulate_keystrokes("enter");
    wait_shell("control panel page", || opened(&shell).len() == 1);
    assert_eq!(opened(&shell), [panel]);
    assert!(!super::path_bar::editing_path(cx));

    let games = "shell:::{ED228FDF-9EA8-4870-83B1-96B02CFE0D52}";
    cx.dispatch_action(FocusPathBar);
    cx.simulate_input(games);
    cx.simulate_keystrokes("enter");
    wait_shell("shell object", || opened(&shell).len() == 2);
    assert_eq!(opened(&shell)[1], games);

    // The bare object, as Explorer's address bar takes it, is opened as `shell:` + it.
    cx.dispatch_action(FocusPathBar);
    cx.simulate_input("::{ED228FDF-9EA8-4870-83B1-96B02CFE0D52}");
    cx.simulate_keystrokes("enter");
    wait_shell("bare object", || opened(&shell).len() == 3);
    assert_eq!(opened(&shell)[2], games);

    // A folder here is still opened here, and the shell is not asked.
    cx.dispatch_action(FocusPathBar);
    cx.simulate_input("docs");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "enter docs", loaded(r"C:\p\docs"));
    assert_eq!(opened(&shell).len(), 3);
}

/// The path bar's list of recent locations: Alt+Down in the box (or the button at the bar's end)
/// opens the folders visited or typed lately, newest first and each once, the keyboard on the
/// list; Enter on one goes there; its last row forgets them all.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "Windows folder names ignore case")]
fn the_path_bar_lists_recent_locations(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    for dir in [r"C:\a", r"C:\b", r"C:\c"] {
        fs.insert_many(dir, 1);
    }
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\a");
    wait_until(cx, &view, "load", loaded(r"C:\a"));
    // The settings keep spellings apart; the list shows a place once.
    cx.update(|_, cx| {
        SettingsStore::global(cx).read(cx).state.change(|st| {
            st.recent = [r"C:\c", r"C:\b", r"c:\B\", r"C:\a"]
                .map(PathBuf::from)
                .to_vec();
        });
    });
    let rows = |view: &Entity<Explorer>, cx: &mut VisualTestContext| {
        view.update(cx, |v, _| v.path_popup_rows_for_test())
            .map(|rows| rows.into_iter().map(|row| row.0).collect::<Vec<_>>())
    };

    cx.dispatch_action(FocusPathBar);
    cx.simulate_keystrokes("alt-down");
    cx.run_until_parked();
    assert_eq!(
        rows(&view, cx),
        Some(vec![
            r"C:\c".to_owned(),
            r"C:\b".to_owned(),
            r"C:\a".to_owned(),
            t!("menu.clear_history").into_owned(),
        ])
    );
    assert!(
        !super::path_bar::editing_path(cx),
        "the list takes the keyboard from the box"
    );

    // Down to the second row, Enter: there.
    cx.simulate_keystrokes("down down enter");
    wait_until(cx, &view, "a recent folder", loaded(r"C:\b"));
    assert_eq!(rows(&view, cx), None, "the list closed");

    // F4 opens it too; the last row forgets the locations.
    cx.dispatch_action(FocusPathBar);
    cx.simulate_keystrokes("f4");
    cx.run_until_parked();
    assert_eq!(rows(&view, cx).map(|r| r.len()), Some(4));
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(
            SettingsStore::global(cx)
                .read(cx)
                .state
                .get()
                .recent
                .is_empty()
        );
    });
    cx.dispatch_action(FocusPathBar);
    cx.simulate_keystrokes("alt-down");
    cx.run_until_parked();
    assert_eq!(rows(&view, cx), Some(Vec::new()), "nothing to list");
}

/// #479: Home has the path bar too, reading "Home". Ctrl+L there edits it with an empty box and
/// Home stays; Esc gives the keyboard back to Home with nothing changed; a click on the bar's
/// blank end edits it as on a folder; a path typed there and Enter opens it in this tab, Home
/// giving way, and Back comes back to Home.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn home_has_the_path_bar(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\t", 1);
    fs.insert_many(r"C:\Work\Reports", 2);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\t");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\t"));
    let refresh = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
    };
    let page = shown_page;
    let stop = super::sidebar_keys::keyboard_stop;
    let editing = editing_path;
    let home = Some(t!("home.title").into_owned());

    open_home(cx, false);
    refresh(cx);
    assert_eq!(page(cx), home);
    assert!(
        cx.debug_bounds("home-path-row").is_some(),
        "Home has the row"
    );
    assert!(
        cx.debug_bounds("crumb-home").is_some(),
        "the bar reads Home"
    );
    assert_eq!(stop(cx), "list0", "the page has the keyboard");

    // Ctrl+L: an empty box with the keyboard in it, Home still shown.
    cx.simulate_keystrokes("ctrl-l");
    refresh(cx);
    assert!(editing(cx));
    assert_eq!(view.update(cx, |v, cx| v.path_text(cx)), "");
    assert_eq!(stop(cx), "path");
    assert_eq!(page(cx), home, "Home stays");

    // Esc: back to Home with the keyboard, nothing opened.
    cx.simulate_input(r"C:\Wo");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(!editing(cx));
    assert_eq!(page(cx), home);
    assert_eq!(stop(cx), "list0", "the keyboard is back on Home");
    assert_eq!(
        view.update(cx, |v, _| v.current_path().map(Path::to_path_buf)),
        Some(PathBuf::from(r"C:\t")),
        "the folder under Home is as it was"
    );

    // A click on the blank end edits it, as on a folder page.
    let blank = cx
        .debug_bounds("path-blank")
        .expect("the blank end is drawn");
    cx.simulate_click(blank.center(), gpui::Modifiers::none());
    refresh(cx);
    assert!(editing(cx), "a click edits the path");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(!editing(cx));
    assert_eq!(page(cx), home);

    // A path typed and Enter: the folder opens in this tab and Home gives way.
    cx.simulate_keystrokes("ctrl-l");
    cx.simulate_input(r"C:\Work\Reports");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "the typed folder", loaded(r"C:\Work\Reports"));
    refresh(cx);
    assert_eq!(page(cx), None, "Home gave way");
    assert_eq!(
        ws.update(cx, |ws, _| ws.tab_views().count()),
        1,
        "the same tab"
    );
    assert!(!editing(cx));
    assert!(cx.debug_bounds("home-path-row").is_none());

    // Back: Home again, as from a folder picked on it.
    cx.simulate_keystrokes("ctrl-alt-left");
    refresh(cx);
    assert_eq!(page(cx), home, "back from the typed folder shows Home");
}

/// A full path to a file typed or pasted in the path bar (with the quotes "Copy as path" adds)
/// opens the file with its default app and shows its folder with it selected, like Explorer.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn path_bar_file_path_opens_file_and_selects_it(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\home", 1);
    let name = "Quarterly Review — 11月專案.docx";
    fs.insert_dir(
        r"C:\team\報告\Monthly\202611",
        vec![file("other.txt", 1), file(name, 10)],
    );
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\home");
    wait_until(cx, &view, "start folder", loaded(r"C:\home"));
    let target = PathBuf::from(r"C:\team\報告\Monthly\202611").join(name);
    cx.dispatch_action(FocusPathBar);
    cx.run_until_parked();
    cx.simulate_input(&format!("\"{}\"", target.display()));
    cx.simulate_keystrokes("enter");
    wait_until(
        cx,
        &view,
        "the file's folder",
        loaded(r"C:\team\報告\Monthly\202611"),
    );
    wait_until(cx, &view, "the file selected", |v| {
        selected_name(v).as_deref() == Some(name)
    });
    wait_shell("file opened", || !shell.opened.lock().is_empty());
    assert_eq!(*shell.opened.lock(), [target]);
    view.update(cx, |v, _| {
        assert!(v.error.is_none() && v.failed.is_none(), "not an error");
        assert!(
            shell.ran.lock().is_empty(),
            "a quoted path is not a command"
        );
        assert_eq!(
            v.history
                .back_target()
                .and_then(arke_core::Location::as_folder),
            Some(Path::new(r"C:\home"))
        );
    });
}

fn settle_path_bar(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

/// #366: parent segments shrink/truncate to keep the full clickable hierarchy visible before
/// collapsing into "…", and only collapse into "…" when even minimum truncated widths overflow.
#[gpui::test]
fn path_bar_truncates_parents_before_collapsing_to_ellipsis(cx: &mut TestAppContext) {
    #[cfg(windows)]
    let (chain, deep) = (
        [
            r"Z:\",
            r"Z:\workspace",
            r"Z:\workspace\long_department_name",
            r"Z:\workspace\long_department_name\long_project_group",
            r"Z:\workspace\long_department_name\long_project_group\arke_spotcobuild",
        ],
        r"Z:\workspace\long_department_name\long_project_group\arke_spotcobuild",
    );
    #[cfg(not(windows))]
    let (chain, deep) = (
        [
            "/",
            "/workspace",
            "/workspace/long_department_name",
            "/workspace/long_department_name/long_project_group",
            "/workspace/long_department_name/long_project_group/arke_spotcobuild",
        ],
        "/workspace/long_department_name/long_project_group/arke_spotcobuild",
    );
    let fs = FakeFs::new();
    for p in chain {
        fs.insert_many(p, 1);
    }
    let (ws, cx) = setup_workspace(cx, fs, deep);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load deep", loaded(deep));

    // Wide window: all 5 crumbs untruncated, no "…".
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(650.)));
    settle_path_bar(cx);
    let full_dept_w = cx
        .debug_bounds("crumb-2")
        .expect("department crumb drawn")
        .size
        .width;
    let full_current_w = cx
        .debug_bounds("crumb-4")
        .expect("current crumb drawn")
        .size
        .width;
    assert!(cx.debug_bounds("crumb-more").is_none());

    // Constrained window: full untruncated path doesn't fit, yet ALL parents stay visible and
    // clickable (truncated), with no "…" collapse, and the 16-char current folder stays whole.
    let mut saw_truncated_full_hierarchy = false;
    for width in (520..=1100_u16).rev().step_by(20) {
        cx.simulate_resize(gpui::size(gpui::px(f32::from(width)), gpui::px(650.)));
        settle_path_bar(cx);
        let dept = cx.debug_bounds("crumb-2");
        let current = cx.debug_bounds("crumb-4");
        let more = cx.debug_bounds("crumb-more");
        if more.is_none()
            && let (Some(dept), Some(current)) = (dept, current)
            && dept.size.width < full_dept_w - gpui::px(4.)
        {
            // All 5 segments visible at once while parent truncated and current folder intact.
            assert_eq!(
                crumbs(cx).len(),
                5,
                "{width} px: full hierarchy visible: {:?}",
                crumbs(cx)
            );
            assert!(
                (current.size.width - full_current_w).abs() <= gpui::px(1.),
                "{width} px: 16-char current folder kept whole ({:?} vs {:?})",
                current.size.width,
                full_current_w
            );
            saw_truncated_full_hierarchy = true;
            break;
        }
    }
    assert!(
        saw_truncated_full_hierarchy,
        "expected constrained width where parents truncate without collapsing to …"
    );

    // Very narrow window: only when segments genuinely can't fit at minimum widths does "…" appear.
    cx.simulate_resize(gpui::size(gpui::px(420.), gpui::px(650.)));
    settle_path_bar(cx);
    assert!(
        cx.debug_bounds("crumb-more").is_some(),
        "narrow bar falls back to … collapse"
    );
    assert!(
        cx.debug_bounds("crumb-4").is_some(),
        "current folder remains visible"
    );
}

/// #366 benchmark: reproduces the live `828 x 662` window on a 5-segment path matching
/// `Z:\home\spotco\RobeatsDev\robeatsds` (and a tighter `740 x 662` window): neither outer `>`
/// chevron is drawn, ALL 5 segments from root to `robeatsds` remain visible and clickable (no
/// `…`), `robeatsds` stays 100% untruncated, and the bar uses its full width without a huge gap
/// before the recent button (`v`).
#[gpui::test]
fn benchmark_828x662_shows_all_parents_and_full_current_folder(cx: &mut TestAppContext) {
    #[cfg(windows)]
    let (chain, dir, expected) = (
        [
            r"Z:\",
            r"Z:\home",
            r"Z:\home\spotco",
            r"Z:\home\spotco\RobeatsDev",
            r"Z:\home\spotco\RobeatsDev\robeatsds",
        ],
        r"Z:\home\spotco\RobeatsDev\robeatsds",
        ["Z:", "home", "spotco", "RobeatsDev", "robeatsds"],
    );
    #[cfg(not(windows))]
    let (chain, dir, expected) = (
        [
            "/",
            "/home",
            "/home/spotco",
            "/home/spotco/RobeatsDev",
            "/home/spotco/RobeatsDev/robeatsds",
        ],
        "/home/spotco/RobeatsDev/robeatsds",
        ["/", "home", "spotco", "RobeatsDev", "robeatsds"],
    );
    let fs = FakeFs::new();
    for p in chain {
        fs.insert_many(p, 1);
    }
    let (ws, cx) = setup_workspace(cx, fs, dir);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load benchmark", loaded(dir));

    // Measure full untruncated width of `robeatsds` at wide window first.
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(662.)));
    settle_path_bar(cx);
    let full_parent_w = cx
        .debug_bounds("crumb-3")
        .expect("RobeatsDev drawn")
        .size
        .width;
    let full_current_w = cx
        .debug_bounds("crumb-4")
        .expect("robeatsds drawn")
        .size
        .width;

    // Exact benchmark window size (828 x 662) and an even tighter 740 x 662 window.
    for width in [828_u16, 740] {
        cx.simulate_resize(gpui::size(gpui::px(f32::from(width)), gpui::px(662.)));
        settle_path_bar(cx);
        assert!(
            cx.debug_bounds("crumb-roots").is_none(),
            "{width} px: no leading > chevron"
        );
        assert!(
            cx.debug_bounds("crumb-tail").is_none(),
            "{width} px: no trailing > chevron"
        );
        assert!(
            cx.debug_bounds("crumb-more").is_none(),
            "{width} px: all 5 segments stay visible without collapsing to …"
        );
        assert_eq!(
            crumbs(cx),
            expected,
            "{width} px: every folder from root to current is visible"
        );
        let current = cx.debug_bounds("crumb-4").expect("robeatsds drawn");
        assert!(
            (current.size.width - full_current_w).abs() <= gpui::px(1.),
            "{width} px: robeatsds must never be truncated ({:?} vs full {:?})",
            current.size.width,
            full_current_w
        );
        // No huge wasted gap between current folder and `v` when parents are truncated.
        let recent = cx.debug_bounds("path-recent").expect("recent button drawn");
        assert!(
            current.right() <= recent.left() + gpui::px(1.),
            "{width} px: current folder stays clear of recent button"
        );
        let parent_truncated = cx
            .debug_bounds("crumb-3")
            .is_some_and(|b| b.size.width < full_parent_w - gpui::px(1.));
        if parent_truncated {
            let gap = recent.left() - current.right();
            assert!(
                gap <= gpui::px(24.),
                "{width} px: path bar should use its full width instead of leaving a {gap:?} gap"
            );
        }
    }
}

/// #366: a current folder longer than 16 characters keeps at least its first 16 characters visible
/// while ancestor buttons shrink first.
#[gpui::test]
fn path_bar_keeps_16_char_current_folder_floor(cx: &mut TestAppContext) {
    let long_current = "arke_spotcobuild_extra_long_folder";
    #[cfg(windows)]
    let (chain, deep) = (
        [
            r"Z:\".to_owned(),
            r"Z:\workspace".to_owned(),
            r"Z:\workspace\long_ancestor_folder_one".to_owned(),
            r"Z:\workspace\long_ancestor_folder_one\long_ancestor_folder_two".to_owned(),
            format!(
                r"Z:\workspace\long_ancestor_folder_one\long_ancestor_folder_two\{long_current}"
            ),
        ],
        format!(r"Z:\workspace\long_ancestor_folder_one\long_ancestor_folder_two\{long_current}"),
    );
    #[cfg(not(windows))]
    let (chain, deep) = (
        [
            "/".to_owned(),
            "/workspace".to_owned(),
            "/workspace/long_ancestor_folder_one".to_owned(),
            "/workspace/long_ancestor_folder_one/long_ancestor_folder_two".to_owned(),
            format!("/workspace/long_ancestor_folder_one/long_ancestor_folder_two/{long_current}"),
        ],
        format!("/workspace/long_ancestor_folder_one/long_ancestor_folder_two/{long_current}"),
    );
    let fs = FakeFs::new();
    for p in &chain {
        fs.insert_many(p, 1);
    }
    let (ws, cx) = setup_workspace(cx, fs, &deep);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load long current", loaded(&deep));
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(650.)));
    settle_path_bar(cx);

    let floor_16_w = cx.update(|window, _| {
        let text = crate::explorer::text_width(
            window,
            "arke_spotcobuild…",
            crate::theme::fs_15(),
            crate::theme::FW_STRONG,
        )
        .ceil();
        // Leading chevron + text + horizontal button padding.
        crate::explorer::crumb_chevron_w() + text + crate::theme::s_4() * 2.
    });
    let full_ancestor_w = cx
        .debug_bounds("crumb-2")
        .expect("ancestor drawn")
        .size
        .width;

    // Narrow across widths where ancestors must shrink; current folder must stay >= 16-char floor
    // whenever the bar can hold it, and stay inside the bar even in an ultra-narrow window.
    let mut checked = false;
    for width in [1000_u16, 900, 800, 720] {
        cx.simulate_resize(gpui::size(gpui::px(f32::from(width)), gpui::px(650.)));
        settle_path_bar(cx);
        let current = cx.debug_bounds("crumb-4").expect("current folder drawn");
        let bar = cx.debug_bounds("path-bar").expect("path bar drawn");
        assert!(
            current.right() <= bar.right() + gpui::px(1.),
            "{width} px: current folder stays inside bar"
        );
        assert!(
            current.size.width >= floor_16_w - gpui::px(1.),
            "{width} px: current folder ({:?}) fell below 16-char floor ({floor_16_w:?})",
            current.size.width
        );
        if cx
            .debug_bounds("crumb-2")
            .is_some_and(|a| a.size.width < full_ancestor_w - gpui::px(4.))
        {
            checked = true;
        }
    }
    assert!(
        checked,
        "expected ancestor to shrink while current kept 16-char floor"
    );

    // Ultra-narrow window where even "… › 16-char-floor" exceeds the bar: still stays inside bar.
    cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(650.)));
    settle_path_bar(cx);
    let current = cx.debug_bounds("crumb-4").expect("current folder drawn");
    let bar = cx.debug_bounds("path-bar").expect("path bar drawn");
    assert!(
        current.right() <= bar.right() + gpui::px(1.),
        "640 px: current folder stays inside bar ({current:?} vs {bar:?})"
    );
}

/// #366: clicking the current (rightmost) folder button enters text edit/select mode with the
/// full path selected; clicking an ancestor navigates to it; clicking chevrons still opens menus.
#[gpui::test]
fn clicking_current_folder_edits_path_while_ancestors_navigate(cx: &mut TestAppContext) {
    #[cfg(windows)]
    let (root, ws_dir, parent, dir, sub) = (
        r"Z:\",
        r"Z:\workspace",
        r"Z:\workspace\dev",
        r"Z:\workspace\dev\arke_spotcobuild",
        r"Z:\workspace\dev\arke_spotcobuild\crates",
    );
    #[cfg(not(windows))]
    let (root, ws_dir, parent, dir, sub) = (
        "/",
        "/workspace",
        "/workspace/dev",
        "/workspace/dev/arke_spotcobuild",
        "/workspace/dev/arke_spotcobuild/crates",
    );
    let fs = FakeFs::new();
    fs.insert_dir(root, vec![super::dir("workspace")]);
    fs.insert_dir(ws_dir, vec![super::dir("dev")]);
    fs.insert_dir(
        parent,
        vec![super::dir("arke_spotcobuild"), super::dir("sibling")],
    );
    fs.insert_dir(dir, vec![super::dir("crates")]);
    fs.insert_many(sub, 1);

    let (ws, cx) = setup_workspace(cx, fs, dir);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load dir", loaded(dir));
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(650.)));
    settle_path_bar(cx);
    assert!(!editing_path(cx));

    // Click the current (rightmost) breadcrumb button (excluding its leading chevron).
    let chev = crate::explorer::crumb_chevron_w();
    let current = cx.debug_bounds("crumb-3").expect("current crumb drawn");
    let click_pt = gpui::point(
        current.left() + chev + (current.size.width - chev) / 2.,
        current.center().y,
    );
    cx.simulate_click(click_pt, gpui::Modifiers::none());
    settle_path_bar(cx);

    assert!(editing_path(cx), "clicking current folder enters edit mode");
    let shown = arke_core::path::shown_text(Path::new(dir));
    assert_eq!(view.update(cx, |v, cx| v.path_text(cx)), shown);
    // All path text is selected: typing replaces the entire path at once.
    cx.simulate_input("x");
    cx.run_until_parked();
    assert_eq!(view.update(cx, |v, cx| v.path_text(cx)), "x");

    // Escape exits edit mode without changing folder.
    cx.simulate_keystrokes("escape");
    settle_path_bar(cx);
    assert!(!editing_path(cx));
    assert_eq!(
        view.read_with(cx, |v, _| v.current_path().map(Path::to_path_buf)),
        Some(PathBuf::from(dir))
    );

    // Clicking the leading chevron inside crumb-3 still opens the sibling folder menu (not edit).
    let current = cx.debug_bounds("crumb-3").expect("current crumb drawn");
    let chevron_pt = gpui::point(current.left() + chev / 2., current.center().y);
    cx.simulate_click(chevron_pt, gpui::Modifiers::none());
    settle_path_bar(cx);
    assert!(!editing_path(cx), "chevron opens menu, not edit mode");
    wait_until(cx, &view, "sibling popup loaded", |v| {
        v.path_popup_rows_for_test()
            .is_some_and(|rows| rows.iter().any(|(n, ..)| n == "sibling"))
    });
    cx.simulate_keystrokes("escape");
    settle_path_bar(cx);

    // Clicking an ancestor breadcrumb button still navigates to that ancestor.
    let ancestor = cx.debug_bounds("crumb-2").expect("ancestor crumb drawn");
    let ancestor_pt = gpui::point(
        ancestor.left() + chev + (ancestor.size.width - chev) / 2.,
        ancestor.center().y,
    );
    cx.simulate_click(ancestor_pt, gpui::Modifiers::none());
    wait_until(cx, &view, "navigated to ancestor", loaded(parent));
    assert!(!editing_path(cx));
}

/// #366: when a very narrow path bar falls back to `"…"`, clicking `"…"` lists the collapsed
/// ancestors and picking one navigates straight to it.
#[gpui::test]
fn clicking_ellipsis_lists_collapsed_ancestors_and_navigates(cx: &mut TestAppContext) {
    #[cfg(windows)]
    let (chain, target, deep) = (
        [
            r"Z:\",
            r"Z:\alpha_folder",
            r"Z:\alpha_folder\beta_folder",
            r"Z:\alpha_folder\beta_folder\gamma_folder",
            r"Z:\alpha_folder\beta_folder\gamma_folder\delta_folder",
            r"Z:\alpha_folder\beta_folder\gamma_folder\delta_folder\current_folder",
        ],
        r"Z:\alpha_folder\beta_folder\gamma_folder",
        r"Z:\alpha_folder\beta_folder\gamma_folder\delta_folder\current_folder",
    );
    #[cfg(not(windows))]
    let (chain, target, deep) = (
        [
            "/",
            "/alpha_folder",
            "/alpha_folder/beta_folder",
            "/alpha_folder/beta_folder/gamma_folder",
            "/alpha_folder/beta_folder/gamma_folder/delta_folder",
            "/alpha_folder/beta_folder/gamma_folder/delta_folder/current_folder",
        ],
        "/alpha_folder/beta_folder/gamma_folder",
        "/alpha_folder/beta_folder/gamma_folder/delta_folder/current_folder",
    );
    let fs = FakeFs::new();
    for p in chain {
        fs.insert_many(p, 1);
    }
    let (ws, cx) = setup_workspace(cx, fs, deep);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load deep", loaded(deep));

    cx.simulate_resize(gpui::size(gpui::px(420.), gpui::px(650.)));
    settle_path_bar(cx);
    let more = cx
        .debug_bounds("crumb-more")
        .expect("narrow bar collapses middle ancestors into …");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    settle_path_bar(cx);
    let rows = view
        .read_with(cx, |v, _| v.path_popup_rows_for_test())
        .expect("collapsed levels popup opened");
    let gamma_ix = rows
        .iter()
        .position(|(name, ..)| name == "gamma_folder")
        .expect("gamma_folder listed in collapsed popup");
    // Highlight via Down arrow and accept with Enter so we verify full keyboard/popup navigation.
    for _ in 0..=gamma_ix {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "navigated via ellipsis popup", loaded(target));
}

/// #366: in a narrow bar carrying a search-results tag, the current folder never clamps to 0 px.
#[gpui::test]
fn narrow_bar_with_search_tag_keeps_current_folder_visible(cx: &mut TestAppContext) {
    #[cfg(windows)]
    let (chain, deep) = (
        [
            r"Z:\",
            r"Z:\workspace",
            r"Z:\workspace\projects",
            r"Z:\workspace\projects\robeatsds",
        ],
        r"Z:\workspace\projects\robeatsds",
    );
    #[cfg(not(windows))]
    let (chain, deep) = (
        [
            "/",
            "/workspace",
            "/workspace/projects",
            "/workspace/projects/robeatsds",
        ],
        "/workspace/projects/robeatsds",
    );
    let fs = FakeFs::new();
    for p in chain {
        fs.insert_many(p, 1);
    }
    let (ws, cx) = setup_workspace(cx, fs, deep);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load deep", loaded(deep));

    // Trigger a folder search so `path-search-tag` shares the path bar with the breadcrumbs.
    cx.dispatch_action(super::FocusSearch);
    cx.simulate_input("a");
    cx.simulate_keystrokes("enter");
    settle_path_bar(cx);
    cx.simulate_resize(gpui::size(gpui::px(560.), gpui::px(650.)));
    settle_path_bar(cx);

    let current = cx
        .debug_bounds("crumb-3")
        .expect("current folder stays drawn alongside search tag");
    assert!(
        current.size.width > gpui::px(20.),
        "current folder must stay visible beside search tag, got {:?}",
        current.size.width
    );
}

/// Hovering any path-bar folder button (parent or current) displays a Settings-style tooltip with
/// the destination path of that button.
#[gpui::test]
fn hovering_path_bar_crumbs_shows_destination_path_tooltip(cx: &mut TestAppContext) {
    #[cfg(windows)]
    let (chain, root_tip, parent_tip, current_tip) = (
        [
            r"Z:\",
            r"Z:\home",
            r"Z:\home\spotco",
            r"Z:\home\spotco\RobeatsDev",
            r"Z:\home\spotco\RobeatsDev\robeatsds",
        ],
        r"Z:\",
        r"Z:\home\spotco\RobeatsDev",
        r"Z:\home\spotco\RobeatsDev\robeatsds",
    );
    #[cfg(not(windows))]
    let (chain, root_tip, parent_tip, current_tip) = (
        [
            "/",
            "/home",
            "/home/spotco",
            "/home/spotco/RobeatsDev",
            "/home/spotco/RobeatsDev/robeatsds",
        ],
        "/",
        "/home/spotco/RobeatsDev",
        "/home/spotco/RobeatsDev/robeatsds",
    );
    let fs = FakeFs::new();
    for p in chain {
        fs.insert_many(p, 1);
    }
    let (ws, cx) = setup_workspace(cx, fs, current_tip);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load benchmark", loaded(current_tip));
    super::screen::connect(cx);

    cx.simulate_resize(gpui::size(gpui::px(828.), gpui::px(662.)));
    settle_path_bar(cx);

    let hover_tip = |cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>| -> Vec<String> {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle_path_bar(cx);
        assert!(
            cx.debug_bounds("tooltip-card").is_some(),
            "tooltip-card shown at {at:?}"
        );
        super::screen::Screen::read(cx)
            .with_role("Tooltip")
            .map(|tip| tip.label().to_owned())
            .collect()
    };
    let clear_hover = |cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(
            gpui::point(gpui::px(800.), gpui::px(600.)),
            None,
            gpui::Modifiers::none(),
        );
        settle_path_bar(cx);
        assert!(
            cx.debug_bounds("tooltip-card").is_none(),
            "tooltip dismissed when pointer leaves"
        );
    };

    let chev = crate::explorer::crumb_chevron_w();
    // Root parent button (no leading chevron).
    let root_b = cx.debug_bounds("crumb-0").expect("root crumb drawn");
    assert_eq!(hover_tip(cx, root_b.center()), [root_tip]);
    clear_hover(cx);

    // Intermediate parent button (past its leading › separator).
    let parent_b = cx.debug_bounds("crumb-3").expect("parent crumb drawn");
    let parent_pt = gpui::point(
        parent_b.left() + chev + (parent_b.size.width - chev) / 2.,
        parent_b.center().y,
    );
    assert_eq!(hover_tip(cx, parent_pt), [parent_tip]);
    clear_hover(cx);

    // Current folder button (past its leading › separator).
    let current_b = cx.debug_bounds("crumb-4").expect("current crumb drawn");
    let current_pt = gpui::point(
        current_b.left() + chev + (current_b.size.width - chev) / 2.,
        current_b.center().y,
    );
    assert_eq!(hover_tip(cx, current_pt), [current_tip]);
    clear_hover(cx);
}

/// Regression (Major): clicking the current folder crumb while Search Results are shown returns
/// to that folder (leaving search mode) rather than entering path-edit mode.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn clicking_current_crumb_in_search_mode_exits_search_instead_of_editing(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\work", vec![dir("sub")]);
    fs.insert_dir(r"C:\work\sub", vec![file("needle.txt", 10)]);
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::new(FakeShell::default()), r"C:\work\sub");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\work\sub"));
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(700.)));
    settle_path_bar(cx);

    cx.dispatch_action(FocusSearch);
    cx.run_until_parked();
    cx.simulate_input("needle");
    wait_until(cx, &view, "search hits", |v| {
        v.search.mode && v.search.results.as_ref().is_some_and(|r| !r.searching)
    });
    cx.simulate_keystrokes("down");
    settle_path_bar(cx);

    let chev = crate::explorer::crumb_chevron_w();
    let current_b = cx.debug_bounds("crumb-2").expect("current crumb drawn");
    let current_pt = gpui::point(
        current_b.left() + chev + (current_b.size.width - chev) / 2.,
        current_b.center().y,
    );
    cx.simulate_click(current_pt, gpui::Modifiers::none());
    settle_path_bar(cx);

    assert!(
        !editing_path(cx),
        "clicking current crumb in search mode must not enter path edit"
    );
    assert!(
        !view.read_with(cx, |v, _| v.search.mode),
        "clicking current crumb in search mode returns to the folder"
    );
}

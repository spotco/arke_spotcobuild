// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for the operation center's list (#403): the header lines up with the rows and
//! always offers the same buttons, a hairline separates the header and each job from the next,
//! a job's icon and button sit on the middle of its text, a long name gives way before the item
//! count, and the list stays inside a short, narrow window.

use gpui::{Bounds, Pixels, px};

use super::*;
use crate::op_center::OpCenter;
use crate::shell::{OpOutcome, OpProgress};

/// A name too long for the list, so the title has to be shortened.
const LONG_NAME: &str = "ClassifiedArchitectureReview-final-draft-2026-11-25.docx";

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    let selector: &'static str = selector.to_owned().leak();
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} should be drawn"))
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
    let selector: &'static str = selector.to_owned().leak();
    cx.debug_bounds(selector).is_some()
}

/// The same position, give or take rounding to device pixels.
fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(0.5)
}

/// A pane on `C:\o` in a window of `width` × `height`.
fn pane(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
) -> (Entity<Explorer>, &mut VisualTestContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\o");
    wait_until(cx, &view, "load", loaded(r"C:\o"));
    cx.simulate_resize(gpui::size(px(width), px(height)));
    (view, cx)
}

/// `finished` finished copies, then a running copy of [`LONG_NAME`] and three more items (the
/// newest, so the list's first row). Returns the running job's progress: holding it keeps the job
/// running.
fn add_jobs(cx: &mut VisualTestContext, finished: usize) -> Arc<OpProgress> {
    cx.update(|_, cx| {
        for i in 0..finished {
            let (id, _) = OpCenter::begin(cx, "op.copy", Some((format!("done-{i}.txt"), 1)));
            OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
        }
        let (_, progress) = OpCenter::begin(cx, "op.copy", Some((LONG_NAME.to_owned(), 4)));
        progress
    })
}

/// Opens the list from its button in the title row.
fn open_list(cx: &mut VisualTestContext, view: &Entity<Explorer>) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let button = bounds(cx, "op-center");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        view.update(cx, |v, _| v.ops_list.is_open()),
        "the list is open"
    );
}

/// #2821 / #384: the operation history button stays accessible in the sidebar on every page
/// (even with 0 jobs, opening a clean empty state), and shows running jobs as soon as one starts.
#[gpui::test]
fn the_button_is_on_the_pages_too(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let (_ws, cx) = setup_workspace(cx, fs, r"C:\o");
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    for page in ["Home", "the Recycle Bin", "Settings"] {
        match page {
            "Home" => open_home(cx, false),
            "Settings" => click_drawn(cx, "open-settings"),
            _ => open_recycle(cx),
        }
        cx.run_until_parked();
        let button = bounds(cx, "op-center");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(drawn(cx, "op-center-panel"), "{page}: empty panel opens");
        assert!(drawn(cx, "op-center-empty"), "{page}: empty state shown");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let (id, _progress) =
            cx.update(|_, cx| OpCenter::begin(cx, "op.copy", Some((LONG_NAME.to_owned(), 4))));
        cx.run_until_parked();
        let button = bounds(cx, "op-center");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(drawn(cx, "op-center-panel"), "{page}: the list opens");
        assert!(drawn(cx, "op-center-row-0"), "{page}: running job listed");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.update(|_, cx| {
            OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
            OpCenter::clear_finished(cx);
        });
        cx.run_until_parked();
    }
}

/// A copy that took a while is said to be done in a status line, which a screen reader reads
/// without the keyboard going there; a short one isn't.
#[gpui::test]
fn a_screen_reader_hears_that_a_long_copy_is_done(cx: &mut TestAppContext) {
    fn heard(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        super::screen::Screen::read(cx)
            .labels("Status")
            .into_iter()
            .filter(|label| label.contains(LONG_NAME))
            .collect()
    }
    let (_view, cx) = pane(cx, 1200., 800.);
    super::screen::connect(cx);
    let copy = |cx: &mut VisualTestContext, took: Duration| {
        cx.update(|_, cx| {
            let (id, _) = OpCenter::begin(cx, "op.copy", Some((LONG_NAME.to_owned(), 1)));
            OpCenter::backdate(cx, took);
            OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
        });
    };
    copy(cx, Duration::from_secs(1));
    assert_eq!(heard(cx), Vec::<String>::new());
    copy(cx, Duration::from_secs(30));
    let lines = heard(cx);
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// #384: routine finished operations stay quiet in Operation History without firing an OS
/// completion notification, while long-running failures in the background still notify.
#[gpui::test]
fn a_long_copy_done_in_the_background_is_notified(cx: &mut TestAppContext) {
    let (_view, cx) = pane(cx, 1200., 800.);
    let end = |cx: &mut VisualTestContext, took: u64, result: &Result<OpOutcome, String>| {
        cx.update(|_, cx| {
            let (id, _) = OpCenter::begin(cx, "op.copy", Some(("a.txt".to_owned(), 2)));
            OpCenter::backdate(cx, Duration::from_secs(took));
            OpCenter::finish(cx, id, "op.copy", result);
        });
        cx.run_until_parked();
        cx.update(|_, cx| OpCenter::notified_for_test(cx))
    };
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(end(cx, 30, &Ok(OpOutcome::Done)), [], "Arke is in front");
    assert_eq!(
        end(cx, 30, &Err("No room left".to_owned())),
        [],
        "failure in front uses in-app error toast"
    );

    cx.deactivate_window();
    assert_eq!(end(cx, 3, &Ok(OpOutcome::Done)), [], "too short");
    assert_eq!(end(cx, 30, &Ok(OpOutcome::Cancelled)), [], "cancelled");
    assert_eq!(
        end(cx, 30, &Ok(OpOutcome::Done)),
        [],
        "routine completion stays quiet in Operation History"
    );
    let told = end(cx, 30, &Err("No room left".to_owned()));
    assert_eq!(
        told.len(),
        1,
        "a background failure still notifies: {told:?}"
    );
    assert!(told[0].1.contains("No room left"), "{told:?}");
}

/// The header spans the rows' width and its buttons end where the rows' buttons do, set apart
/// from them by a hairline; jobs are separated by hairlines (none after the last); a job's icon
/// and Cancel sit on the middle of its text; and the title keeps "(4 items)" whole while the
/// name gives way.
#[gpui::test]
fn the_ops_list_lines_up_and_keeps_the_item_count(cx: &mut TestAppContext) {
    let (view, cx) = pane(cx, 1200., 800.);
    let _running = add_jobs(cx, 2);
    open_list(cx, &view);

    let header = bounds(cx, "op-center-header");
    let row = bounds(cx, "op-center-row-0");
    assert!(
        near(header.left(), row.left()) && near(header.right(), row.right()),
        "the header lines up with the rows: {header:?} / {row:?}"
    );
    let actions = bounds(cx, "op-center-header-actions");
    let cancel = bounds(cx, "op-center-action-0");
    assert!(
        near(actions.right(), cancel.right()),
        "the header's buttons end where the rows' do: {actions:?} / {cancel:?}"
    );
    let pause = bounds(cx, "op-center-pause");
    let clear = bounds(cx, "op-center-clear");
    assert!(
        clear.left() - pause.right() >= px(3.5) && near(pause.center().y, clear.center().y),
        "Pause queue and Clear finished side by side, apart: {pause:?} / {clear:?}"
    );

    let header_rule = bounds(cx, "op-center-header-rule");
    assert!(
        header_rule.top() >= header.bottom() && header_rule.bottom() <= row.top(),
        "a hairline between the header and the first job: {header_rule:?}"
    );
    let rules = (0..6)
        .filter(|i| drawn(cx, &format!("op-center-rule-{i}")))
        .count();
    assert_eq!(rules, 2, "three jobs, a hairline between each two");
    let second = bounds(cx, "op-center-row-1");
    let rule = bounds(cx, "op-center-rule-1");
    assert!(
        rule.top() >= row.bottom() && rule.bottom() <= second.top(),
        "the hairline sits between the jobs: {row:?} / {rule:?} / {second:?}"
    );

    let icon = bounds(cx, "op-center-row-0-icon");
    let text = bounds(cx, "op-center-row-0-text");
    assert!(
        text.size.height > icon.size.height * 2.,
        "title, status line and progress bar: {text:?}"
    );
    assert!(
        near(icon.center().y, text.center().y),
        "the icon on the job's middle, not its first line: {icon:?} / {text:?}"
    );
    assert!(
        near(cancel.center().y, text.center().y),
        "Cancel on the job's middle: {cancel:?} / {text:?}"
    );

    let count = bounds(cx, "op-center-row-0-count");
    assert!(
        count.size.width > px(0.) && count.left() > text.left() && count.right() <= text.right(),
        "\"4 items)\" shows whole at the end of the title: {count:?} / {text:?}"
    );
    let name = bounds(cx, "op-center-row-0-name");
    assert!(
        name.size.width >= crate::theme::s_32() - px(0.5) && name.right() <= count.left(),
        "a few letters of the name are left, before the count: {name:?} / {count:?}"
    );
    let title = cx.update(|_, cx| OpCenter::jobs(cx).last().unwrap().title());
    assert!(title.ends_with("(4 items)"), "{title}");
}

/// The header offers Pause queue and Clear finished whatever the list holds: only a running job,
/// then only finished ones. Clear finished then empties the list and closes it.
#[gpui::test]
fn the_ops_list_always_offers_the_same_header_buttons(cx: &mut TestAppContext) {
    let (view, cx) = pane(cx, 1200., 800.);
    let running = add_jobs(cx, 0);
    open_list(cx, &view);
    assert!(
        drawn(cx, "op-center-pause") && drawn(cx, "op-center-clear"),
        "while a job runs"
    );

    cx.update(|_, cx| {
        let id = OpCenter::jobs(cx).last().unwrap().id;
        OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
    });
    drop(running);
    cx.run_until_parked();
    assert!(
        drawn(cx, "op-center-pause") && drawn(cx, "op-center-clear"),
        "once it finished"
    );
    assert!(
        !drawn(cx, "op-center-rule-1"),
        "one job, no hairline after it"
    );

    let clear = bounds(cx, "op-center-clear");
    cx.simulate_click(clear.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| OpCenter::jobs(cx).is_empty()));
    assert!(
        !view.update(cx, |v, _| v.ops_list.is_open()),
        "nothing left: closed"
    );
}

/// In a short, narrow window the list ends inside the window and scrolls, under its button
/// rather than pushed up over it, and the header's buttons stay inside it.
#[gpui::test]
fn the_ops_list_fits_a_short_narrow_window(cx: &mut TestAppContext) {
    let (view, cx) = pane(cx, 480., 300.);
    let _running = add_jobs(cx, 12);
    open_list(cx, &view);

    let window = cx.update(|window, _| window.viewport_size());
    let button = bounds(cx, "op-center");
    let panel = bounds(cx, "op-center-panel");
    assert!(
        panel.top() >= button.bottom(),
        "under its button: {button:?} / {panel:?}"
    );
    assert!(
        panel.bottom() <= window.height && panel.left() >= px(0.) && panel.right() <= window.width,
        "inside the window ({window:?}): {panel:?}"
    );
    let actions = bounds(cx, "op-center-header-actions");
    assert!(
        actions.left() >= panel.left() && actions.right() <= panel.right(),
        "the header's buttons inside the list: {actions:?} / {panel:?}"
    );
}

/// However a producer counted, an operation that ended well shows complete: one that never
/// reported, and one that stopped short of its own total. One that was cancelled keeps what it
/// did.
#[gpui::test]
fn a_finished_job_always_shows_complete(cx: &mut TestAppContext) {
    let start = |cx: &mut TestAppContext| {
        cx.update(|cx| OpCenter::begin(cx, "op.copy", Some(("a.txt".to_owned(), 1))))
    };
    let (silent, silent_progress) = start(cx);
    let (short, short_progress) = start(cx);
    short_progress.set_work_total(4, false);
    short_progress.add_work_done(1);
    let (stopped, stopped_progress) = start(cx);
    stopped_progress.set_work_total(4, false);
    stopped_progress.add_work_done(1);
    assert_eq!(silent_progress.work().fraction(), None);
    assert_eq!(short_progress.work().fraction(), Some(0.25));

    cx.update(|cx| {
        OpCenter::finish::<String>(cx, silent, "op.copy", &Ok(OpOutcome::Done));
        OpCenter::finish::<String>(cx, short, "op.copy", &Ok(OpOutcome::Done));
        OpCenter::finish::<String>(cx, stopped, "op.copy", &Ok(OpOutcome::Cancelled));
    });
    assert!(silent_progress.work().is_complete());
    assert_eq!(silent_progress.work().fraction(), Some(1.0));
    assert!(short_progress.work().is_complete());
    assert_eq!(short_progress.work().fraction(), Some(1.0));
    assert_eq!(stopped_progress.work().fraction(), Some(0.25));
}

/// Completing routine file operations (copy, move, delete, new file) produces NO unseen
/// yellow/orange dot on the File operations button across sidebar row, collapsed rail, peek
/// overlay, and title-bar button; only an unseen failure shows the indicator dot (cleared once
/// opened).
#[gpui::test]
fn completed_operations_show_no_unseen_dot_across_all_surfaces(cx: &mut TestAppContext) {
    // 1. Standalone PaneHost (TitleBar style).
    let (view, cx) = pane(cx, 1200., 800.);
    cx.update(|_, cx| {
        for (verb, name) in [
            ("op.copy", "a.txt"),
            ("op.move", "b.txt"),
            ("op.recycle", "c.txt"),
            ("op.new_file", "d.txt"),
        ] {
            let (id, _) = OpCenter::begin(cx, verb, Some((name.to_owned(), 1)));
            OpCenter::finish::<String>(cx, id, verb, &Ok(OpOutcome::Done));
        }
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        !drawn(cx, "op-center-unseen-dot"),
        "title-bar op-center must not draw unseen dot for completed jobs"
    );

    // A failed operation still draws the failure indicator dot until the list is opened.
    cx.update(|_, cx| {
        let (id, _) = OpCenter::begin(cx, "op.copy", Some(("fail.txt".to_owned(), 1)));
        OpCenter::finish(cx, id, "op.copy", &Err("Disk full".to_owned()));
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        drawn(cx, "op-center-unseen-dot"),
        "failed job shows error indicator dot"
    );
    open_list(cx, &view);
    // Opening the list marks the failure seen; closing it keeps the dot cleared.
    let button = bounds(cx, "op-center");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        !drawn(cx, "op-center-unseen-dot"),
        "indicator clears once opened"
    );
}

/// Sidebar expanded row, collapsed rail icon, and collapsed peek overlay all omit the unseen dot
/// after routine file operations complete.
#[gpui::test]
fn sidebar_rail_and_peek_show_no_unseen_dot_on_completed_ops(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let (_ws, cx) = setup_workspace(cx, fs, r"C:\o");
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    cx.update(|_, cx| {
        for (verb, name) in [
            ("op.copy", "a.txt"),
            ("op.move", "b.txt"),
            ("op.delete_permanently", "c.txt"),
        ] {
            let (id, _) = OpCenter::begin(cx, verb, Some((name.to_owned(), 1)));
            OpCenter::finish::<String>(cx, id, verb, &Ok(OpOutcome::Done));
        }
    });
    cx.run_until_parked();

    // Expanded sidebar row.
    assert!(drawn(cx, "op-center"));
    assert!(
        !drawn(cx, "op-center-unseen-dot"),
        "expanded sidebar row must not draw unseen dot"
    );

    // Collapsed sidebar rail.
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.settings.sidebar_collapsed = true;
            s.settings.sidebar_peek = true;
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(drawn(cx, "op-center"));
    assert!(
        !drawn(cx, "op-center-unseen-dot"),
        "collapsed rail icon must not draw unseen dot"
    );

    // Collapsed sidebar hover peek overlay.
    let rail = bounds(cx, "sidebar-rail");
    cx.simulate_mouse_move(
        gpui::point(px(2.), rail.center().y),
        None,
        gpui::Modifiers::none(),
    );
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert!(drawn(cx, "peek-op-center"));
    assert!(
        !drawn(cx, "peek-op-center-unseen-dot"),
        "peek sidebar row must not draw unseen dot"
    );
}

fn right_click(cx: &mut VisualTestContext, selector: &str) {
    let rect = bounds(cx, selector);
    cx.simulate_mouse_down(
        rect.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        rect.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
}

fn wait_clipboard(shell: &FakeShell) -> Option<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while shell.clipboard_text.lock().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    shell.clipboard_text.lock().clone()
}

/// Seeds four finished jobs covering all path combinations (newest first: Copy, Delete,
/// NewFolder, and a pathless job) and returns the pane + fake shell.
fn seed_path_jobs(
    cx: &mut TestAppContext,
) -> (Entity<Explorer>, Arc<FakeShell>, &mut VisualTestContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(cx, fs, Arc::clone(&shell), r"C:\o");
    wait_until(cx, &view, "load", loaded(r"C:\o"));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx).update(cx, |s, cx| {
            s.settings.copy_path_style = crate::settings::CopyPathStyle::Plain;
            cx.notify();
        });
        let (none_id, _) = OpCenter::begin(cx, "op.copy", Some(("mystery.bin".to_owned(), 1)));
        OpCenter::finish::<String>(cx, none_id, "op.copy", &Ok(OpOutcome::Done));

        let (create_id, _) = OpCenter::begin(cx, "op.new_folder", Some(("assets".to_owned(), 1)));
        OpCenter::set_paths(cx, create_id, None, Some(PathBuf::from(r"C:\proj\assets")));
        OpCenter::finish::<String>(cx, create_id, "op.new_folder", &Ok(OpOutcome::Done));

        let (del_id, _) = OpCenter::begin(cx, "op.recycle", Some(("old.log".to_owned(), 1)));
        OpCenter::set_paths(cx, del_id, Some(PathBuf::from(r"C:\tmp\old.log")), None);
        OpCenter::finish::<String>(cx, del_id, "op.recycle", &Ok(OpOutcome::Done));

        let (copy_id, _) = OpCenter::begin(cx, "op.copy", Some(("report.pdf".to_owned(), 1)));
        OpCenter::set_paths(
            cx,
            copy_id,
            Some(PathBuf::from(r"C:\src\report.pdf")),
            Some(PathBuf::from(r"D:\dst\report.pdf")),
        );
        OpCenter::finish::<String>(cx, copy_id, "op.copy", &Ok(OpOutcome::Done));
    });
    open_list(cx, &view);
    (view, shell, cx)
}

/// File Operations flyout renders source and/or destination path lines only when relevant, and
/// omits irrelevant lines (no dest for Delete, no source for NewFolder, neither for pathless).
#[gpui::test]
fn ops_list_renders_only_relevant_path_lines(cx: &mut TestAppContext) {
    let (_view, _shell, cx) = seed_path_jobs(cx);

    assert!(
        drawn(cx, "op-center-row-0-source"),
        "copy shows source path"
    );
    assert!(drawn(cx, "op-center-row-0-dest"), "copy shows dest path");

    assert!(
        drawn(cx, "op-center-row-1-source"),
        "delete shows source path"
    );
    assert!(!drawn(cx, "op-center-row-1-dest"), "delete omits dest path");

    assert!(
        !drawn(cx, "op-center-row-2-source"),
        "new folder omits source path"
    );
    assert!(
        drawn(cx, "op-center-row-2-dest"),
        "new folder shows dest path"
    );

    assert!(
        !drawn(cx, "op-center-row-3-source"),
        "pathless job omits source"
    );
    assert!(
        !drawn(cx, "op-center-row-3-dest"),
        "pathless job omits dest"
    );
}

/// Right-clicking a row opens a compact context menu offering only the applicable copy actions,
/// copies the expected path on click, dismisses on click/Esc/outside-click, and opens no empty
/// menu on pathless rows.
#[gpui::test]
fn ops_list_right_click_menu_copies_relevant_paths_and_dismisses(cx: &mut TestAppContext) {
    let (_view, shell, cx) = seed_path_jobs(cx);

    // Row 3 (no paths): right-click opens no menu.
    right_click(cx, "op-center-row-3");
    assert!(!drawn(cx, "op-center-context-menu"));

    // Row 0 (Copy): both options appear; clicking Copy source path copies and dismisses.
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));
    assert!(drawn(cx, "op-center-copy-source") && drawn(cx, "op-center-copy-dest"));
    *shell.clipboard_text.lock() = None;
    let copy_src = bounds(cx, "op-center-copy-source");
    cx.simulate_click(copy_src.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(drawn(cx, "op-center-panel"));
    assert_eq!(
        wait_clipboard(&shell).as_deref(),
        Some(r"C:\src\report.pdf")
    );

    // Clicking Copy destination path copies destination and dismisses.
    right_click(cx, "op-center-row-0");
    *shell.clipboard_text.lock() = None;
    let copy_dst = bounds(cx, "op-center-copy-dest");
    cx.simulate_click(copy_dst.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert_eq!(
        wait_clipboard(&shell).as_deref(),
        Some(r"D:\dst\report.pdf")
    );

    // Row 1 (Delete): only Copy source path appears; Esc closes menu while keeping panel open.
    right_click(cx, "op-center-row-1");
    assert!(drawn(cx, "op-center-copy-source") && !drawn(cx, "op-center-copy-dest"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(drawn(cx, "op-center-panel"));

    // Row 2 (NewFolder): only Copy destination path appears; clicking outside dismisses menu.
    right_click(cx, "op-center-row-2");
    assert!(!drawn(cx, "op-center-copy-source") && drawn(cx, "op-center-copy-dest"));
    cx.simulate_click(gpui::point(px(10.), px(10.)), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(drawn(cx, "op-center-panel"));
}

/// Real file operations (copy, move, delete, extract, compress) populate `source_path` and
/// `dest_path` on their `OpCenter::Job` records.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn real_file_and_archive_ops_record_source_and_dest_paths(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();
    let sample = src_dir.join("note.txt");
    std::fs::write(&sample, b"hello world").unwrap();

    let fs = FakeFs::new();
    fs.insert_dir(
        src_dir.to_string_lossy().as_ref(),
        vec![file("note.txt", 11)],
    );
    fs.insert_dir(dst_dir.to_string_lossy().as_ref(), vec![]);
    let shell = Arc::new(FakeShell::default());
    let (view, cx) = setup(
        cx,
        fs,
        Arc::clone(&shell),
        src_dir.to_string_lossy().as_ref(),
    );
    wait_until(
        cx,
        &view,
        "load",
        loaded(src_dir.to_string_lossy().as_ref()),
    );

    // 1. Copy single file via `run_transfer`.
    view.update(cx, |v, cx| {
        v.run_transfer(vec![sample.clone()], dst_dir.clone(), false, cx);
    });
    wait_until(cx, &view, "copy done", |v| v.running.count() == 0);
    cx.update(|_, cx| {
        let job = OpCenter::jobs(cx).last().expect("copy job recorded");
        assert_eq!(job.source_path.as_deref(), Some(sample.as_path()));
        assert_eq!(
            job.dest_path.as_deref(),
            Some(dst_dir.join("note.txt").as_path())
        );
        assert_eq!(
            OpCenter::unseen(cx),
            None,
            "completed copy sets no unseen dot"
        );
    });

    // 2. Delete via `run_op`.
    view.update(cx, |v, cx| {
        v.run_op(
            crate::shell::FileOp::Delete {
                paths: vec![sample.clone()],
                recycle: true,
            },
            crate::explorer::ops::OpFollowUp::default(),
            cx,
        );
    });
    wait_until(cx, &view, "delete done", |v| v.running.count() == 0);
    cx.update(|_, cx| {
        let job = OpCenter::jobs(cx).last().expect("delete job recorded");
        assert_eq!(job.source_path.as_deref(), Some(sample.as_path()));
        assert_eq!(job.dest_path, None);
    });

    // 3. Compress a real file into a zip, then extract that zip.
    let zip_src = src_dir.join("pack.txt");
    std::fs::write(&zip_src, b"archive me").unwrap();
    view.update(cx, |v, cx| {
        v.start_compress(&[(zip_src.clone(), false)], cx);
    });
    wait_until(cx, &view, "compress done", |v| v.archives.jobs.is_empty());
    let zip_path = src_dir.join("pack.zip");
    assert!(zip_path.exists(), "zip created at {}", zip_path.display());
    cx.update(|_, cx| {
        let job = OpCenter::jobs(cx).last().expect("compress job recorded");
        assert_eq!(job.verb, "op.compress");
        assert_eq!(job.source_path.as_deref(), Some(zip_src.as_path()));
        assert_eq!(job.dest_path.as_deref(), Some(zip_path.as_path()));
    });

    view.update(cx, |v, cx| {
        v.extract_archive(zip_path.clone(), false, None, cx);
    });
    wait_until(cx, &view, "extract done", |v| v.archives.jobs.is_empty());
    cx.update(|_, cx| {
        let job = OpCenter::jobs(cx).last().expect("extract job recorded");
        assert_eq!(job.verb, "op.extract");
        assert_eq!(job.source_path.as_deref(), Some(zip_path.as_path()));
        assert_eq!(
            job.dest_path.as_deref(),
            Some(src_dir.join("pack").as_path())
        );
    });
}

/// Right-clicking a job row near the right/bottom edge of a short, narrow window clamps the
/// context menu completely inside the viewport.
#[gpui::test]
fn ops_context_menu_clamps_inside_short_narrow_window(cx: &mut TestAppContext) {
    let (view, cx) = pane(cx, 420., 280.);
    cx.update(|_, cx| {
        for i in 0..4 {
            let (id, _) = OpCenter::begin(cx, "op.copy", Some((format!("file-{i}.txt"), 1)));
            OpCenter::set_paths(
                cx,
                id,
                Some(PathBuf::from(format!(r"C:\src\file-{i}.txt"))),
                Some(PathBuf::from(format!(r"D:\dst\file-{i}.txt"))),
            );
            OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
        }
    });
    open_list(cx, &view);

    let viewport = cx.update(|window, _| window.viewport_size());
    let panel = bounds(cx, "op-center-panel");
    // Pick the lowest visible row inside the clipped panel and right-click near its bottom-right
    // corner.
    let target = (0..4)
        .filter_map(|ix| cx.debug_bounds(format!("op-center-row-{ix}").leak()))
        .filter(|rect| rect.top() < panel.bottom())
        .max_by(|a, b| f32::from(a.bottom()).total_cmp(&f32::from(b.bottom())))
        .expect("at least one visible row");
    let click_at = gpui::point(
        target.right().min(panel.right()) - px(4.),
        target.bottom().min(panel.bottom()) - px(4.),
    );
    cx.simulate_mouse_down(click_at, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(click_at, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.run_until_parked();

    let menu = bounds(cx, "op-center-context-menu");
    assert!(
        menu.left() >= px(0.)
            && menu.right() <= viewport.width
            && menu.top() >= px(0.)
            && menu.bottom() <= viewport.height,
        "context menu must stay inside viewport ({viewport:?}): {menu:?}"
    );
}

/// `OpsContextMenu` tracks live `job_id`: it updates when a running job learns its paths, and
/// disappears automatically (clearing stale state) when its job is forgotten, cleared, evicted,
/// or loses its paths while the menu is open.
#[gpui::test]
fn ops_context_menu_disappears_when_job_is_evicted_cleared_or_forgotten(cx: &mut TestAppContext) {
    let (view, cx) = pane(cx, 1200., 800.);

    // 1. Live path update + clearing both paths while menu is open.
    let (running_id, _progress) = cx.update(|_, cx| {
        let (id, progress) = OpCenter::begin(cx, "op.paste", Some(("big.bin".to_owned(), 1)));
        OpCenter::set_paths(cx, id, None, Some(PathBuf::from(r"D:\dst")));
        (id, progress)
    });
    open_list(cx, &view);
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));
    assert!(!drawn(cx, "op-center-copy-source") && drawn(cx, "op-center-copy-dest"));

    cx.update(|_, cx| {
        OpCenter::set_paths(
            cx,
            running_id,
            Some(PathBuf::from(r"C:\src\big.bin")),
            Some(PathBuf::from(r"D:\dst\big.bin")),
        );
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        drawn(cx, "op-center-copy-source") && drawn(cx, "op-center-copy-dest"),
        "open menu reflects live source path once learned"
    );

    cx.update(|_, cx| OpCenter::set_paths(cx, running_id, None, None));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(view.read_with(cx, |v, _| v.ops_list.context_menu.is_none()));

    // 2. Forgetting the job while its menu is open hides and clears the menu.
    cx.update(|_, cx| {
        OpCenter::set_paths(cx, running_id, Some(PathBuf::from(r"C:\src\big.bin")), None);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));
    cx.update(|_, cx| OpCenter::forget(cx, running_id));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(view.read_with(cx, |v, _| v.ops_list.context_menu.is_none()));

    // 3. Clearing finished jobs while a finished job's menu is open hides and clears the menu.
    cx.update(|_, cx| {
        let (id, _) = OpCenter::begin(cx, "op.copy", Some(("done.txt".to_owned(), 1)));
        OpCenter::set_paths(
            cx,
            id,
            Some(PathBuf::from(r"C:\src\done.txt")),
            Some(PathBuf::from(r"D:\dst\done.txt")),
        );
        OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));
    cx.update(|_, cx| OpCenter::clear_finished(cx));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(view.read_with(cx, |v, _| v.ops_list.context_menu.is_none()));

    // 4. Evicting the job past history cap while its menu is open hides and clears the menu.
    cx.update(|_, cx| {
        let (id, _) = OpCenter::begin(cx, "op.copy", Some(("oldest.txt".to_owned(), 1)));
        OpCenter::set_paths(
            cx,
            id,
            Some(PathBuf::from(r"C:\src\oldest.txt")),
            Some(PathBuf::from(r"D:\dst\oldest.txt")),
        );
        OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));
    cx.update(|_, cx| {
        for i in 0..25 {
            let (id, _) = OpCenter::begin(cx, "op.copy", Some((format!("newer-{i}.txt"), 1)));
            OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
        }
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(view.read_with(cx, |v, _| v.ops_list.context_menu.is_none()));
}

/// Pressing `Escape` dismisses the File Operations context menu first and then the flyout even
/// while Recycle Bin or Settings holds focus, while higher-priority overlays like
/// `LocationPalette` still receive `Escape` first.
#[gpui::test]
fn escape_dismisses_ops_menu_then_flyout_while_recycle_bin_or_settings_focused(
    cx: &mut TestAppContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\o", vec![file("a.txt", 1)]);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\o");
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    cx.update(|_, cx| {
        let (id, _) = OpCenter::begin(cx, "op.copy", Some(("report.pdf".to_owned(), 1)));
        OpCenter::set_paths(
            cx,
            id,
            Some(PathBuf::from(r"C:\src\report.pdf")),
            Some(PathBuf::from(r"D:\dst\report.pdf")),
        );
        OpCenter::finish::<String>(cx, id, "op.copy", &Ok(OpOutcome::Done));
    });
    cx.run_until_parked();

    // 1. Recycle Bin focused: Esc closes ops context menu first, then ops flyout, leaving Recycle
    // Bin open.
    open_recycle(cx);
    cx.run_until_parked();
    assert!(drawn(cx, "recycle-views"), "Recycle Bin is shown");
    let button = bounds(cx, "op-center");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(drawn(cx, "op-center-panel"));
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        !drawn(cx, "op-center-context-menu"),
        "first Esc dismisses ops context menu"
    );
    assert!(
        drawn(cx, "op-center-panel"),
        "first Esc leaves ops flyout open"
    );
    assert!(
        drawn(cx, "recycle-views"),
        "first Esc does not close Recycle Bin"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        !drawn(cx, "op-center-panel"),
        "second Esc dismisses ops flyout"
    );
    assert!(
        drawn(cx, "recycle-views"),
        "second Esc keeps Recycle Bin open"
    );

    // 2. Settings focused: Esc closes ops context menu first, then ops flyout, leaving Settings
    // open.
    click_drawn(cx, "open-settings");
    cx.run_until_parked();
    assert!(drawn(cx, "settings-page-title"), "Settings is shown");
    let button = bounds(cx, "op-center");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(drawn(cx, "op-center-panel"));
    right_click(cx, "op-center-row-0");
    assert!(drawn(cx, "op-center-context-menu"));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-context-menu"));
    assert!(drawn(cx, "op-center-panel"));
    assert!(drawn(cx, "settings-page-title"));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!drawn(cx, "op-center-panel"));
    assert!(drawn(cx, "settings-page-title"));

    // 3. Higher-priority overlay guard: when LocationPalette is open over the ops flyout, Esc
    // dismisses the palette first and leaves the ops flyout open until the next Esc.
    let button = bounds(cx, "op-center");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(drawn(cx, "op-center-panel"));
    cx.dispatch_action(crate::workspace::OpenPalette);
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |w, _| w.palette.open.is_some()),
        "LocationPalette opened"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |w, _| w.palette.open.is_none()),
        "first Esc dismisses LocationPalette"
    );
    assert!(
        drawn(cx, "op-center-panel"),
        "ops flyout stays open until palette is dismissed"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        !drawn(cx, "op-center-panel"),
        "next Esc dismisses ops flyout"
    );
}
